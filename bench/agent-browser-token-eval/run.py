#!/usr/bin/env python3
"""Token-cost head-to-head: navigera MCP vs agent-browser CLI+skill.

agent-browser publishes no head-to-head benchmark numbers (its
benchmarks/ is a daemon-vs-daemon latency harness, evals/ tests skill
loading), so this replicates the three-task token test shape used for
the Glazyr comparison (Hacker News first comment, Wikipedia
best-selling games top 3, one precise MDN question; three runs per
task; ground truth captured live before every run; a run counts only
if the answer is right), both arms run here under identical
conditions: same model, same task prompts, token counts summed from
the API response usage of every model turn, skill text included.

Arms:
  navigera       MCP server over stdio: npx -y navigera@0.20.0 mcp,
                 tools verbatim from tools/list.
  agent-browser  one shell tool; system prompt carries the installed
                 skills/agent-browser/SKILL.md stub (3,306 bytes in
                 0.45.1) and the model loads the core guide itself
                 via `agent-browser skills get core`, as a real
                 install instructs. Commands must start with
                 agent-browser (the stub's allowed-tools). A fresh
                 AGENT_BROWSER_SESSION per run isolates runs, as a
                 fresh MCP server does for navigera.

Modes (bench/agent-browser-token-eval/config.json):
  smoke  no model spend: key balance/headroom, grader controls
         (wrong answers must fail), live ground-truth fetchers, and a
         scripted navigate to each task URL through each arm.
  run    the paid runs for the arms/tasks/reps in the config,
         sequentially, under a cumulative spend cap.

Key: OPENROUTER_API_KEY in the environment.
"""
import html
import json
import os
import re
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
API = "https://openrouter.ai/api/v1/chat/completions"
KEY_URL = "https://openrouter.ai/api/v1/auth/key"
RESULT_CAP = 200_000  # chars of one tool result handed to the model, both arms
RUN_TIMEOUT = 600     # seconds per run
SPEND_CAP = 4.00      # USD cumulative per dispatch; abort beyond it

ARMS = {
    "navigera": ["npx", "-y", "navigera@0.20.0", "mcp"],
}
NAV_TOOL = {"navigera": "browser_navigate"}
AGENT_BROWSER = "agent-browser"  # 0.45.1, installed by the workflow

SHELL_TOOL = [{"type": "function", "function": {
    "name": "bash",
    "description": "Run one shell command and return its stdout and stderr.",
    "parameters": {"type": "object",
                   "properties": {"command": {"type": "string"}},
                   "required": ["command"]}}}]


def skill_stub():
    """The installed skill stub, read from the global npm install."""
    root = subprocess.run(["npm", "root", "-g"], capture_output=True,
                          text=True, timeout=60).stdout.strip()
    path = Path(root) / "agent-browser" / "skills" / "agent-browser" / "SKILL.md"
    return path.read_text(), str(path)


def shell_run(command, session, timeout=180):
    if not re.match(r"^\s*agent-browser(\s|$)", command):
        return "ERROR: only agent-browser commands are allowed"
    env = dict(os.environ, AGENT_BROWSER_SESSION=session, NO_COLOR="1")
    try:
        r = subprocess.run(["bash", "-c", command], capture_output=True,
                           text=True, timeout=timeout, env=env)
    except subprocess.TimeoutExpired:
        return f"ERROR: command timed out after {timeout}s"
    out = r.stdout
    if r.stderr.strip():
        out += "\n[stderr] " + r.stderr
    if r.returncode != 0:
        out = f"[exit {r.returncode}]\n" + out
    return out

SYSTEM = ("You are a browsing agent. Use the provided tools to "
          "complete the task. When you have the answer, reply with only "
          "the answer requested, no extra commentary.")

TASKS = {
    "hn": {
        "url": "https://news.ycombinator.com",
        "prompt": ("Go to Hacker News at "
                   "https://news.ycombinator.com . Open the comments page "
                   "for the top story (the first story listed) and quote "
                   "the first comment on that page exactly. Reply with "
                   "only the quoted comment text."),
    },
    "wiki": {
        "url": "https://en.wikipedia.org/wiki/List_of_best-selling_video_games",
        "prompt": ("Go to "
                   "https://en.wikipedia.org/wiki/List_of_best-selling_video_games "
                   "and pull the top 3 rows of the best-selling video games "
                   "table. Reply with only those 3 rows: rank, title, and "
                   "sales figure for each."),
    },
    "mdn": {
        "url": "https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/text-wrap",
        "prompt": ("Go to "
                   "https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/text-wrap "
                   ". According to MDN, for `text-wrap: balance`, what is "
                   "the maximum number of lines of text supported in "
                   "Chromium, and what is the maximum in Firefox? Reply "
                   "with only the two numbers labeled by browser."),
    },
}


def get(url):
    req = urllib.request.Request(url, headers={"User-Agent": "Mozilla/5.0"})
    with urllib.request.urlopen(req, timeout=30) as r:
        return r.read().decode("utf-8", "replace")


def norm(text):
    text = html.unescape(re.sub(r"<[^>]+>", " ", text or ""))
    return re.sub(r"[^a-z0-9]+", " ", text.lower()).strip()


# ---------------------------------------------------------------- ground truth

def gt_hn():
    top = json.loads(get("https://hacker-news.firebaseio.com/v0/topstories.json"))[0]
    story = json.loads(get(f"https://hacker-news.firebaseio.com/v0/item/{top}.json"))
    kid = story["kids"][0]
    comment = json.loads(get(f"https://hacker-news.firebaseio.com/v0/item/{kid}.json"))
    return {"story_id": top, "story_title": story.get("title"),
            "comment_id": kid, "comment_by": comment.get("by"),
            "comment_text": html.unescape(re.sub(r"<[^>]+>", " ", comment.get("text", "")))}


def gt_wiki():
    page = get(TASKS["wiki"]["url"])
    table = re.findall(r'<table class="wikitable[^"]*"[^>]*>(.*?)</table>', page, re.S)[0]
    rows = []
    for row in re.findall(r"<tr[^>]*>(.*?)</tr>", table, re.S):
        cells = [re.sub(r"\s+", " ", html.unescape(re.sub(r"<[^>]+>", " ", c))).strip()
                 for c in re.findall(r"<t[hd][^>]*>(.*?)</t[hd]>", row, re.S)]
        if len(cells) < 3 or cells[0] == "Rank":
            continue
        if re.match(r"^\d", cells[0]):
            title, sales = cells[1], cells[2]
        else:
            title, sales = cells[0], cells[1]
        sales = re.sub(r"[^0-9.]", "", sales)
        if title and sales:
            rows.append({"title": title, "sales_millions": sales})
        if len(rows) == 3:
            break
    if len(rows) != 3:
        raise RuntimeError(f"wiki ground truth parsed {len(rows)} rows")
    return {"top3": rows}


def gt_mdn():
    page = norm(get(TASKS["mdn"]["url"]))
    ok = "six or less for chromium" in page and "ten or less for firefox" in page
    if not ok:
        raise RuntimeError("MDN page no longer states six/Chromium and ten/Firefox")
    return {"chromium": "six", "firefox": "ten"}


GROUND_TRUTH = {"hn": gt_hn, "wiki": gt_wiki, "mdn": gt_mdn}


# ---------------------------------------------------------------- graders

def grade_hn(answer, gt):
    words = norm(gt["comment_text"]).split()
    ans = " " + norm(answer) + " "
    if len(words) < 10:
        return all(f" {w} " in ans for w in words)
    return any(" " + " ".join(words[i:i + 10]) + " " in ans
               for i in range(len(words) - 9))


def grade_wiki(answer, gt):
    ans = norm(answer)
    for row in gt["top3"]:
        if norm(row["title"]) not in ans:
            return False
        sales = row["sales_millions"].rstrip("0").rstrip(".") \
            if "." in row["sales_millions"] else row["sales_millions"]
        if not re.search(rf"\b{re.escape(sales)}\b", ans):
            return False
    return True


def grade_mdn(answer, gt):
    # Clause by clause, so a swapped pair ("Chromium: 10, Firefox: 6")
    # fails instead of matching both numbers against both browsers.
    assigned = {}
    for clause in re.split(r"[.;\n,]|\band\b", (answer or "").lower()):
        browsers = re.findall(r"chromium|firefox", clause)
        numbers = re.findall(r"\b(?:six|6|ten|10)\b", clause)
        if len(browsers) == 1 and numbers:
            assigned.setdefault(browsers[0], set()).update(numbers)
        elif len(browsers) == 2 and len(numbers) == 2:
            # One clause, both browsers: pair in order of appearance.
            tokens = re.findall(r"chromium|firefox|\b(?:six|6|ten|10)\b", clause)
            seq_b = [t for t in tokens if t in ("chromium", "firefox")]
            seq_n = [t for t in tokens if t not in ("chromium", "firefox")]
            for b, n in zip(seq_b, seq_n):
                assigned.setdefault(b, set()).add(n)
    return bool(assigned.get("chromium", set()) & {"six", "6"}) and \
        bool(assigned.get("firefox", set()) & {"ten", "10"})


GRADERS = {"hn": grade_hn, "wiki": grade_wiki, "mdn": grade_mdn}


def grader_controls():
    """Correct answers pass, wrong answers fail, for every grader."""
    checks = []
    hn_gt = {"comment_text": "It's deeper than this. I've been thinking "
                            "about this a lot lately, especially as I write."}
    checks.append(("hn correct", grade_hn(
        "It's deeper than this. I've been thinking about this a lot lately", hn_gt)))
    checks.append(("hn wrong (nested reply)", not grade_hn(
        "Completely different words from some other comment entirely here now", hn_gt)))
    wiki_gt = {"top3": [{"title": "Tetris", "sales_millions": "520"},
                        {"title": "Minecraft", "sales_millions": "425"},
                        {"title": "Grand Theft Auto V", "sales_millions": "235"}]}
    checks.append(("wiki correct", grade_wiki(
        "1. Tetris — 520 million\n2. Minecraft — 425 million\n"
        "3. Grand Theft Auto V — 235 million", wiki_gt)))
    checks.append(("wiki wrong sales", not grade_wiki(
        "Tetris 300, Minecraft 425, Grand Theft Auto V 235", wiki_gt)))
    checks.append(("wiki missing row", not grade_wiki(
        "Tetris 520, Minecraft 425", wiki_gt)))
    checks.append(("mdn correct", grade_mdn("Chromium: 6\nFirefox: 10", {})))
    checks.append(("mdn correct words", grade_mdn(
        "six or less for Chromium and ten or less for Firefox", {})))
    checks.append(("mdn swapped", not grade_mdn("Chromium: 10\nFirefox: 6", {})))
    checks.append(("mdn wrong", not grade_mdn("Chromium: 4\nFirefox: 8", {})))
    for name, ok in checks:
        print(f"  control {name}: {'ok' if ok else 'FAILED'}")
    return all(ok for _, ok in checks)


# ---------------------------------------------------------------- MCP client

class Mcp:
    def __init__(self, arm):
        self.arm = arm
        env = dict(os.environ)
        self.proc = subprocess.Popen(
            ARMS[arm], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True, encoding="utf-8",
            errors="replace", env=env)
        self.next_id = 0
        self.stderr_tail = []
        threading.Thread(target=self._drain, daemon=True).start()
        self.call("initialize", {
            "protocolVersion": "2025-03-26", "capabilities": {},
            "clientInfo": {"name": "mcp-token-eval", "version": "1.0"}})
        self.notify("notifications/initialized", {})

    def _drain(self):
        for line in self.proc.stderr:
            self.stderr_tail.append(line.rstrip())
            del self.stderr_tail[:-20]

    def _send(self, obj):
        self.proc.stdin.write(json.dumps(obj) + "\n")
        self.proc.stdin.flush()

    def notify(self, method, params):
        self._send({"jsonrpc": "2.0", "method": method, "params": params})

    def call(self, method, params, timeout=300):
        self.next_id += 1
        rid = self.next_id
        self._send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
        deadline = time.time() + timeout
        while time.time() < deadline:
            line = self.proc.stdout.readline()
            if not line:
                raise RuntimeError(f"{self.arm} MCP server closed stdout; "
                                   f"stderr tail: {self.stderr_tail[-5:]}")
            line = line.strip()
            if not line:
                continue
            try:
                msg = json.loads(line)
            except json.JSONDecodeError:
                continue
            if msg.get("id") != rid:
                continue
            if "error" in msg:
                raise RuntimeError(f"{self.arm} {method} error: {msg['error']}")
            return msg.get("result") or {}
        raise RuntimeError(f"{self.arm} {method} timed out after {timeout}s")

    def tools(self):
        result = self.call("tools/list", {})
        return result.get("tools") or []

    def tool_call(self, name, arguments):
        result = self.call("tools/call", {"name": name, "arguments": arguments})
        parts = []
        for item in result.get("content") or []:
            if item.get("type") == "text":
                parts.append(item.get("text", ""))
            else:
                parts.append(json.dumps(item)[:2000])
        if result.get("structuredContent") is not None and not parts:
            parts.append(json.dumps(result["structuredContent"]))
        text = "\n".join(parts)
        if result.get("isError"):
            text = "ERROR: " + text
        return text

    def close(self):
        try:
            self.proc.stdin.close()
        except Exception:
            pass
        try:
            self.proc.wait(timeout=10)
        except Exception:
            self.proc.kill()


def openai_tools(mcp_tools):
    tools = []
    for t in mcp_tools:
        schema = dict(t.get("inputSchema") or {"type": "object", "properties": {}})
        schema.pop("$schema", None)
        schema.setdefault("type", "object")
        schema.setdefault("properties", {})
        tools.append({"type": "function", "function": {
            "name": t["name"],
            "description": t.get("description", ""),
            "parameters": schema}})
    return tools


# ---------------------------------------------------------------- model loop

def chat(key, model, messages, tools):
    # max_tokens caps the in-flight credit reservation; observed
    # per-turn outputs are a few hundred tokens on both arms.
    body = {"model": model, "messages": messages, "tools": tools,
            "tool_choice": "auto", "max_tokens": 4096,
            "usage": {"include": True}}
    data = json.dumps(body).encode()
    last = None
    for attempt in range(6):
        req = urllib.request.Request(API, data=data, method="POST")
        req.add_header("Content-Type", "application/json")
        req.add_header("Authorization", f"Bearer {key}")
        try:
            with urllib.request.urlopen(req, timeout=300) as r:
                return json.loads(r.read().decode())
        except urllib.error.HTTPError as e:
            detail = e.read().decode("utf-8", "replace")[:300]
            last = f"HTTP {e.code}: {detail}"
            if e.code == 402:
                # In-flight budget contention on the shared key:
                # wait for concurrent requests to settle, then retry.
                time.sleep(45 * (attempt + 1))
                continue
            if e.code not in (429, 500, 502, 503, 504):
                break
        except Exception as e:
            last = f"{type(e).__name__}: {e}"
        time.sleep(5 * (attempt + 1))
    raise RuntimeError(last or "request failed")


def run_one(key, model, arm, task_id, rep, max_turns):
    gt_before = GROUND_TRUTH[task_id]()
    record = {"arm": arm, "task": task_id, "rep": rep, "model": model,
              "ground_truth_before": gt_before}
    started = time.time()
    mcp = None
    session = f"eval-{task_id}-{rep}-{int(started)}"
    try:
        if arm == "navigera":
            mcp = Mcp(arm)
            tools = openai_tools(mcp.tools())
            record["tool_count"] = len(tools)
            record["tools_bytes"] = len(json.dumps(tools))
            system = SYSTEM
        else:
            stub, stub_path = skill_stub()
            tools = SHELL_TOOL
            record["tool_count"] = 1
            record["skill_stub_bytes"] = len(stub.encode())
            record["skill_stub_path"] = stub_path
            system = SYSTEM + "\n\n" + stub
        messages = [{"role": "system", "content": system},
                    {"role": "user", "content": TASKS[task_id]["prompt"]}]
        turns = tokens_in = tokens_out = tokens_cached = 0
        cost = 0.0
        calls = []
        answer = ""
        error = None
        while turns < max_turns:
            if time.time() - started > RUN_TIMEOUT:
                error = f"run timeout {RUN_TIMEOUT}s"
                break
            try:
                resp = chat(key, model, messages, tools)
            except RuntimeError as e:
                error = str(e)
                break
            turns += 1
            usage = resp.get("usage") or {}
            tokens_in += usage.get("prompt_tokens") or 0
            tokens_out += usage.get("completion_tokens") or 0
            tokens_cached += (usage.get("prompt_tokens_details") or {}).get("cached_tokens") or 0
            cost += usage.get("cost") or 0.0
            choices = resp.get("choices") or []
            if not choices:
                error = "response had no choices"
                break
            msg = choices[0].get("message") or {}
            messages.append(msg)
            tool_calls = msg.get("tool_calls") or []
            if not tool_calls:
                answer = msg.get("content") or ""
                break
            for tc in tool_calls:
                fn = tc.get("function") or {}
                name = fn.get("name", "")
                try:
                    args = json.loads(fn.get("arguments") or "{}")
                except json.JSONDecodeError:
                    args = {}
                t0 = time.time()
                try:
                    if arm == "navigera":
                        text = mcp.tool_call(name, args)
                    else:
                        text = shell_run(args.get("command", ""), session)
                except Exception as e:
                    text = f"ERROR: {type(e).__name__}: {e}"
                truncated = len(text) > RESULT_CAP
                call = {"tool": name, "result_chars": len(text),
                        "truncated": truncated,
                        "seconds": round(time.time() - t0, 2)}
                if arm != "navigera":
                    call["command"] = args.get("command", "")[:200]
                calls.append(call)
                if truncated:
                    text = text[:RESULT_CAP] + "\n[result truncated]"
                messages.append({"role": "tool", "tool_call_id": tc.get("id"),
                                 "content": text})
        else:
            error = f"max turns {max_turns} reached"
        record.update({
            "turns": turns, "tokens_in": tokens_in, "tokens_out": tokens_out,
            "tokens_total": tokens_in + tokens_out,
            "tokens_cached": tokens_cached, "cost_usd": round(cost, 6),
            "wall_seconds": round(time.time() - started, 1),
            "tool_calls": calls, "answer": answer, "error": error,
        })
    finally:
        if mcp is not None:
            mcp.close()
        if arm != "navigera":
            shell_run("agent-browser close", session, timeout=30)
    # HN's top story can move mid-run; accept a match against either capture.
    correct = GRADERS[task_id](record.get("answer", ""), gt_before)
    if task_id == "hn" and not correct:
        try:
            gt_after = gt_hn()
            record["ground_truth_after"] = gt_after
            correct = grade_hn(record.get("answer", ""), gt_after)
        except Exception as e:
            record["ground_truth_after_error"] = str(e)
    record["correct"] = bool(correct and not record.get("error"))
    infra = bool(record.get("error")) and any(
        s in str(record["error"]) for s in ("HTTP 402", "HTTP 429", "closed stdout"))
    record["infrastructure_failure"] = infra
    return record


# ---------------------------------------------------------------- latency
# agent-browser's own benchmarks/scenarios.ts, both CLIs, same fixture.

FORM_HTML = "".join([
    "<html><head><title>Bench</title></head><body>",
    "<h1>Benchmark Page</h1>",
    "<input id='name' type='text' placeholder='Name'>",
    "<input id='email' type='email' placeholder='Email'>",
    "<select id='color'><option value='red'>Red</option>"
    "<option value='blue'>Blue</option></select>",
    "<input id='agree' type='checkbox'>",
    "<textarea id='bio' placeholder='Bio'></textarea>",
    "<button id='submit'>Submit</button>",
    "<p id='status'>Ready</p>",
    "<a id='link' href='javascript:void(0)' "
    "onclick=\"document.getElementById('status').textContent='Clicked'\">"
    "Click me</a>",
    "<ul>",
    "".join(f"<li class='item'>Item {i + 1}</li>" for i in range(20)),
    "</ul></body></html>",
])
INJECT = ("document.open(); document.write(" + json.dumps(FORM_HTML) +
          "); document.close(); 'ok'")


def cli(cmd, env_extra=None, timeout=120):
    env = dict(os.environ, NO_COLOR="1", **(env_extra or {}))
    t0 = time.time()
    r = subprocess.run(cmd, capture_output=True, text=True,
                       timeout=timeout, env=env)
    return (time.time() - t0) * 1000, r


def latency():
    """Their 8 scenarios; setup untimed, 1 warmup + 10 measured."""
    ab_env = {"AGENT_BROWSER_SESSION": "latency-eval"}
    nav = ["navigera", "-s", "latency-eval"]  # 0.20.0, global install
    arms = {
        "agent-browser": {
            "open_blank": lambda: cli(["agent-browser", "open", "about:blank"], ab_env),
            "inject": lambda: cli(["agent-browser", "eval", INJECT], ab_env),
            "snapshot": lambda: cli(["agent-browser", "snapshot"], ab_env),
            "screenshot": lambda: cli(["agent-browser", "screenshot", "/tmp/ab-shot.png"], ab_env),
            "evaluate": lambda: cli(["agent-browser", "eval",
                                     "document.title + ' ' + document.querySelectorAll('li').length"], ab_env),
            "click": lambda: cli(["agent-browser", "click", "#link"], ab_env),
            "fill": lambda v: cli(["agent-browser", "fill", "#name", v], ab_env),
            "close": lambda: cli(["agent-browser", "close"], ab_env),
        },
        "navigera": {
            "open_blank": lambda: cli(nav + ["goto", "about:blank"]),
            "inject": lambda: cli(nav + ["eval", INJECT]),
            "snapshot": lambda: cli(nav + ["ax"]),
            "screenshot": lambda: cli(nav + ["screenshot", "--path", "/tmp/nav-shot.png"]),
            "evaluate": lambda: cli(nav + ["eval",
                                           "document.title + ' ' + document.querySelectorAll('li').length"]),
            "click": lambda: cli(nav + ["click", "--selector", "#link"]),
            "fill": lambda v: cli(nav + ["fill", "--selector", "#name", "--value", v]),
            "close": lambda: cli(nav + ["quit"]),
        },
    }
    scenarios = {}
    cli(nav + ["start"])
    for arm, ops in arms.items():
        print(f"== latency {arm}", flush=True)
        results = {}

        def timed(name, fn):
            samples, errors = [], []
            for i in range(11):  # 1 warmup + 10 measured
                ms, r = fn(i)
                if r.returncode != 0:
                    errors.append((r.stderr or r.stdout)[-200:])
                if i > 0:
                    samples.append(round(ms, 1))
            results[name] = {"samples_ms": samples,
                             "median_ms": round(median(samples), 1),
                             "stdev_ms": round(stdev(samples), 1),
                             "errors": errors}
            print(f"  {name}: median {results[name]['median_ms']} ms "
                  f"stdev {results[name]['stdev_ms']} errors {len(errors)}",
                  flush=True)

        def setup_page():
            ops["open_blank"]()
            ops["inject"]()

        timed("navigate", lambda i: ops["open_blank"]())
        setup_page()
        timed("snapshot", lambda i: ops["snapshot"]())
        timed("screenshot", lambda i: ops["screenshot"]())
        timed("evaluate", lambda i: ops["evaluate"]())
        timed("click", lambda i: ops["click"]())
        timed("fill", lambda i: ops["fill"](f"Benchmark User {i}"))

        def agent_loop(i):
            t0 = time.time()
            ops["snapshot"](); ops["click"](); ops["snapshot"]()
            return (time.time() - t0) * 1000, _Ok()
        timed("agent-loop", agent_loop)

        def full_workflow(i):
            t0 = time.time()
            ops["open_blank"](); ops["inject"](); ops["snapshot"]()
            ops["click"](); ops["fill"]("Agent User")
            ops["evaluate"]()
            ms, r = ops["screenshot"]()
            return (time.time() - t0) * 1000, r
        timed("full-workflow", full_workflow)
        ops["close"]()
        scenarios[arm] = results
    return scenarios


class _Ok:
    returncode = 0
    stdout = stderr = ""


def stdev(values):
    if len(values) < 2:
        return 0.0
    m = sum(values) / len(values)
    return (sum((v - m) ** 2 for v in values) / (len(values) - 1)) ** 0.5


# ---------------------------------------------------------------- modes

def smoke(key, config):
    ok = True
    print("== key headroom (no spend)")
    req = urllib.request.Request(KEY_URL)
    req.add_header("Authorization", f"Bearer {key}")
    with urllib.request.urlopen(req, timeout=30) as r:
        info = (json.loads(r.read().decode()).get("data") or {})
    print(f"  usage=${info.get('usage')} limit={info.get('limit')} "
          f"limit_remaining={info.get('limit_remaining')} "
          f"is_free_tier={info.get('is_free_tier')}")
    print("== grader controls")
    ok = grader_controls() and ok
    print("== task -> origin map + live ground truth")
    for task_id in config["tasks"]:
        gt = GROUND_TRUTH[task_id]()
        print(f"  {task_id} -> {TASKS[task_id]['url']}")
        print(f"    ground truth: {json.dumps(gt)[:240]}")
    for arm in config["arms"]:
        print(f"== scripted drive: {arm}")
        if arm == "navigera":
            mcp = Mcp(arm)
            try:
                tools = mcp.tools()
                size = len(json.dumps(tools))
                print(f"  tools/list: {len(tools)} tools, {size} bytes: "
                      f"{[t['name'] for t in tools]}")
                for task_id in config["tasks"]:
                    t0 = time.time()
                    text = mcp.tool_call(NAV_TOOL[arm], {"url": TASKS[task_id]["url"]})
                    print(f"  navigate {task_id}: {len(text)} chars in "
                          f"{time.time() - t0:.1f}s, head: {text[:160]!r}")
                    if text.startswith("ERROR"):
                        ok = False
            finally:
                mcp.close()
        else:
            stub, stub_path = skill_stub()
            print(f"  skill stub: {len(stub.encode())} bytes at {stub_path}")
            session = "smoke-eval"
            for cmd in ["agent-browser --version",
                        "agent-browser skills get core"]:
                text = shell_run(cmd, session)
                print(f"  {cmd}: {len(text)} chars, head: {text[:160]!r}")
                if text.startswith("ERROR") or text.startswith("[exit"):
                    ok = False
            for task_id in config["tasks"]:
                t0 = time.time()
                text = shell_run(f"agent-browser open {TASKS[task_id]['url']}",
                                 session)
                print(f"  open {task_id}: {len(text)} chars in "
                      f"{time.time() - t0:.1f}s, head: {text[:160]!r}")
                if text.startswith("ERROR") or text.startswith("[exit"):
                    ok = False
            shell_run("agent-browser close", session, timeout=30)
    lat = latency()
    for arm, scenarios in lat.items():
        for name, res in scenarios.items():
            if res["errors"]:
                print(f"  latency {arm} {name}: {len(res['errors'])} errors, "
                      f"first: {res['errors'][0][:160]!r}")
                ok = False
    (HERE / "results.json").write_text(json.dumps(
        {"config": config, "latency": lat}, indent=1))
    print("SMOKE", "OK" if ok else "FAILED")
    return 0 if ok else 1


def median(values):
    s = sorted(values)
    n = len(s)
    return s[n // 2] if n % 2 else (s[n // 2 - 1] + s[n // 2]) / 2


def run(key, config):
    # Warm each arm once (package + browser download) outside the timed runs.
    for arm in config["arms"]:
        print(f"== warmup {arm}", flush=True)
        if arm == "navigera":
            mcp = Mcp(arm)
            try:
                print(f"  {len(mcp.tools())} tools")
                text = mcp.tool_call(NAV_TOOL[arm], {"url": "https://example.com"})
                print(f"  navigate example.com: {len(text)} chars")
            finally:
                mcp.close()
        else:
            print(" ", shell_run("agent-browser open https://example.com",
                                 "warmup-eval")[:160])
            shell_run("agent-browser close", "warmup-eval", timeout=30)
    records = []
    spent = 0.0
    for arm in config["arms"]:
        for rep in range(config.get("rep_start", 1),
                         config.get("rep_start", 1) + config["reps"]):
            for task_id in config["tasks"]:
                if spent > SPEND_CAP:
                    print(f"SPEND CAP ${SPEND_CAP} reached at ${spent:.4f}; stopping")
                    break
                print(f"== run {arm} {task_id} rep{rep}", flush=True)
                rec = run_one(key, config["model"], arm, task_id, rep,
                              config.get("max_turns", 25))
                spent += rec.get("cost_usd") or 0.0
                records.append(rec)
                print(f"  correct={rec['correct']} turns={rec.get('turns')} "
                      f"tokens={rec.get('tokens_total')} "
                      f"(in {rec.get('tokens_in')} cached {rec.get('tokens_cached')} "
                      f"out {rec.get('tokens_out')}) cost=${rec.get('cost_usd')} "
                      f"wall={rec.get('wall_seconds')}s error={rec.get('error')}",
                      flush=True)
                print(f"  answer: {rec.get('answer', '')[:200]!r}", flush=True)
    out = HERE / "results.json"
    out.write_text(json.dumps({"config": config, "records": records,
                               "spent_usd": round(spent, 6)}, indent=1))
    print(f"\n== summary (spent ${spent:.4f}, results in {out})")
    for arm in config["arms"]:
        for task_id in config["tasks"]:
            cell = [r for r in records if r["arm"] == arm and r["task"] == task_id]
            good = [r for r in cell if r["correct"]]
            med = median([r["tokens_total"] for r in good]) if good else None
            print(f"  {arm} {task_id}: correct {len(good)}/{len(cell)} "
                  f"median_tokens_correct={med} "
                  f"all_tokens={[r['tokens_total'] for r in cell]} "
                  f"turns={[r.get('turns') for r in cell]} "
                  f"wall={[r.get('wall_seconds') for r in cell]}")
    return 0


def main():
    config = json.loads((HERE / "config.json").read_text())
    print("config:", json.dumps(config))
    key = os.environ.get("OPENROUTER_API_KEY")
    if not key:
        print("OPENROUTER_API_KEY not set")
        return 2
    if config["mode"] == "smoke":
        return smoke(key, config)
    return run(key, config)


if __name__ == "__main__":
    sys.exit(main())
