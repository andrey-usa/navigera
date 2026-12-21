#!/usr/bin/env python3
"""Token-cost head-to-head: navigera (MCP loop) vs browser-use (own loop).

Browser-use's own published benchmark is BU Bench V2.1: 200 long
multi-step tasks, encrypted task set, weighted-rubric findings judge,
60 minutes per task (browser-use/benchmark v2.1.1). That is not
replicable inside a $4-per-dispatch cap, so this is the pre-registered
fallback: the same three-task token test run against Glazyr on
2026-12-21 (Hacker News first comment, Wikipedia best-selling games
top 3, one precise MDN question; three runs per task; ground truth
captured live before every run; a run counts only if the answer is
right), both arms run here under identical conditions: same driver
model via OpenRouter, same task prompts, token counts summed from the
API response usage of every model turn.

Arms:
  navigera     npx -y navigera@0.20.0 mcp, driven by the MCP loop here
  browser-use  browser-use==1.0.12 Python Agent with its own loop,
               ChatOpenAI(model, base_url=<local counting proxy>)
               forwarding to OpenRouter; the proxy records the usage
               of every model call and enforces the spend cap.
               Local headless Chrome, no cloud browser.

Modes (bench/browser-use-token-eval/config.json):
  smoke  no model spend: key balance/headroom, grader controls
         (wrong answers must fail), live ground-truth fetchers, a
         scripted navigate per task for navigera, and import /
         construction / API-surface checks for browser-use.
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
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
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

SYSTEM = ("You are a browsing agent. Use the provided browser tools to "
          "complete the task. When you have the answer, reply with only "
          "the answer requested, no extra commentary.")

TASKS = {
    "hn": {
        "url": "https://news.ycombinator.com",
        "prompt": ("Use the browser tools to go to Hacker News at "
                   "https://news.ycombinator.com . Open the comments page "
                   "for the top story (the first story listed) and quote "
                   "the first comment on that page exactly. Reply with "
                   "only the quoted comment text."),
    },
    "wiki": {
        "url": "https://en.wikipedia.org/wiki/List_of_best-selling_video_games",
        "prompt": ("Use the browser tools to go to "
                   "https://en.wikipedia.org/wiki/List_of_best-selling_video_games "
                   "and pull the top 3 rows of the best-selling video games "
                   "table. Reply with only those 3 rows: rank, title, and "
                   "sales figure for each."),
    },
    "mdn": {
        "url": "https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/text-wrap",
        "prompt": ("Use the browser tools to go to "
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
    body = {"model": model, "messages": messages, "tools": tools,
            "tool_choice": "auto", "usage": {"include": True}}
    data = json.dumps(body).encode()
    last = None
    for attempt in range(4):
        req = urllib.request.Request(API, data=data, method="POST")
        req.add_header("Content-Type", "application/json")
        req.add_header("Authorization", f"Bearer {key}")
        try:
            with urllib.request.urlopen(req, timeout=300) as r:
                return json.loads(r.read().decode())
        except urllib.error.HTTPError as e:
            detail = e.read().decode("utf-8", "replace")[:300]
            last = f"HTTP {e.code}: {detail}"
            if e.code not in (429, 500, 502, 503, 504):
                break
        except Exception as e:
            last = f"{type(e).__name__}: {e}"
        time.sleep(5 * (attempt + 1))
    raise RuntimeError(last or "request failed")


def run_one(key, model, arm, task_id, rep, max_turns):
    gt_before = GROUND_TRUTH[task_id]()
    mcp = Mcp(arm)
    record = {"arm": arm, "task": task_id, "rep": rep, "model": model,
              "ground_truth_before": gt_before}
    started = time.time()
    try:
        tools = openai_tools(mcp.tools())
        record["tool_count"] = len(tools)
        messages = [{"role": "system", "content": SYSTEM},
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
                    text = mcp.tool_call(name, args)
                except Exception as e:
                    text = f"ERROR: {type(e).__name__}: {e}"
                truncated = len(text) > RESULT_CAP
                calls.append({"tool": name, "result_chars": len(text),
                              "truncated": truncated,
                              "seconds": round(time.time() - t0, 2)})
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
        mcp.close()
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



# ------------------------------------------------------- counting proxy
# Browser-use runs its own loop; routing its model calls through this
# local proxy gives token/cost counts from the same API usage field the
# navigera arm sums, and a hard spend cap inside the arm.

class CountingProxy:
    def __init__(self, key):
        self.key = key
        self.records = []          # one usage dict per model call
        self.spent = 0.0
        proxy = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def do_POST(self):
                length = int(self.headers.get("Content-Length") or 0)
                raw = self.rfile.read(length)
                if proxy.spent > SPEND_CAP:
                    body = json.dumps({"error": {"message": "spend cap",
                                                 "code": 402}}).encode()
                    self.send_response(402)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
                try:
                    payload = json.loads(raw or b"{}")
                except json.JSONDecodeError:
                    payload = {}
                payload["usage"] = {"include": True}
                if payload.get("stream"):
                    payload.setdefault("stream_options",
                                       {})["include_usage"] = True
                data = json.dumps(payload).encode()
                req = urllib.request.Request(API, data=data, method="POST")
                req.add_header("Content-Type", "application/json")
                req.add_header("Authorization", f"Bearer {proxy.key}")
                try:
                    resp = urllib.request.urlopen(req, timeout=300)
                except urllib.error.HTTPError as e:
                    body = e.read()
                    self.send_response(e.code)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
                ctype = resp.headers.get("Content-Type", "application/json")
                self.send_response(resp.status)
                self.send_header("Content-Type", ctype)
                if "text/event-stream" in ctype:
                    self.end_headers()
                    buf = b""
                    while True:
                        chunk = resp.read(8192)
                        if not chunk:
                            break
                        self.wfile.write(chunk)
                        self.wfile.flush()
                        buf += chunk
                    for line in buf.decode("utf-8", "replace").splitlines():
                        if line.startswith("data:") and '"usage"' in line:
                            try:
                                usage = json.loads(line[5:]).get("usage")
                            except json.JSONDecodeError:
                                usage = None
                            if usage:
                                proxy._record(usage)
                else:
                    body = resp.read()
                    try:
                        usage = json.loads(body).get("usage")
                    except json.JSONDecodeError:
                        usage = None
                    if usage:
                        proxy._record(usage)
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def _record(self, usage):
        self.records.append(usage)
        self.spent += usage.get("cost") or 0.0

    def snapshot(self):
        return len(self.records), self.spent

    def totals_since(self, mark):
        recs = self.records[mark[0]:]
        return {
            "model_calls": len(recs),
            "tokens_in": sum(u.get("prompt_tokens") or 0 for u in recs),
            "tokens_out": sum(u.get("completion_tokens") or 0 for u in recs),
            "tokens_cached": sum(
                (u.get("prompt_tokens_details") or {}).get("cached_tokens") or 0
                for u in recs),
            "cost_usd": round(sum(u.get("cost") or 0.0 for u in recs), 6),
        }


def browser_use_objects(key, model, proxy_port):
    from browser_use import Agent, Browser, ChatOpenAI
    llm = ChatOpenAI(model, base_url=f"http://127.0.0.1:{proxy_port}/v1",
                     api_key=key)
    kwargs = {"headless": True}
    chrome = os.environ.get("CHROME_BIN")
    if chrome:
        kwargs["executable_path"] = chrome
    browser = Browser("chromium", **kwargs)
    return Agent, llm, browser


def run_one_browser_use(key, model, task_id, rep, proxy):
    import asyncio
    gt_before = GROUND_TRUTH[task_id]()
    record = {"arm": "browser-use", "task": task_id, "rep": rep,
              "model": model, "ground_truth_before": gt_before}
    mark = proxy.snapshot()
    started = time.time()
    answer, error, steps = "", None, None
    try:
        Agent, llm, browser = browser_use_objects(key, model, proxy.port)
        # judge=False: grading is the deterministic grader here;
        # browser-use's built-in judge would add model calls that
        # are evaluation, not browsing.
        agent = Agent(TASKS[task_id]["prompt"], llm=llm, browser=browser,
                      judge=False)
        result = asyncio.run(asyncio.wait_for(agent.run(),
                                              timeout=RUN_TIMEOUT))
        final = getattr(result, "final_result", None)
        answer = final() if callable(final) else str(result)
        answer = answer or ""
        for attr in ("number_of_steps", "steps"):
            val = getattr(result, attr, None)
            if isinstance(val, int):
                steps = val
                break
        record["result_attrs"] = [a for a in dir(result)
                                  if not a.startswith("_")][:60]
    except Exception as e:
        error = f"{type(e).__name__}: {e}"[:500]
    totals = proxy.totals_since(mark)
    record.update({
        "turns": totals["model_calls"], "steps": steps,
        "tokens_in": totals["tokens_in"],
        "tokens_out": totals["tokens_out"],
        "tokens_total": totals["tokens_in"] + totals["tokens_out"],
        "tokens_cached": totals["tokens_cached"],
        "cost_usd": totals["cost_usd"],
        "wall_seconds": round(time.time() - started, 1),
        "answer": answer, "error": error,
    })
    correct = GRADERS[task_id](answer, gt_before)
    if task_id == "hn" and not correct:
        try:
            gt_after = gt_hn()
            record["ground_truth_after"] = gt_after
            correct = grade_hn(answer, gt_after)
        except Exception as e:
            record["ground_truth_after_error"] = str(e)
    record["correct"] = bool(correct and not error)
    record["infrastructure_failure"] = bool(error) and any(
        s in str(error) for s in ("402", "429", "spend cap"))
    return record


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
        if arm == "browser-use":
            print("== scripted drive: browser-use (import + construct, no spend)")
            try:
                import inspect
                import browser_use
                print(f"  version: {getattr(browser_use, '__version__', '?')}")
                for name in ("Agent", "Browser", "ChatOpenAI"):
                    cls = getattr(browser_use, name)
                    print(f"  {name}{inspect.signature(cls)}")
                proxy = CountingProxy(key)
                Agent, llm, browser = browser_use_objects(
                    key, config["model"], proxy.port)
                print(f"  llm/browser constructed; proxy on {proxy.port}")
                print("  Browser methods: "
                      f"{[a for a in dir(browser) if not a.startswith('_')]}")
                agent = Agent("smoke", llm=llm, browser=browser)
                print("  Agent methods: "
                      f"{[a for a in dir(agent) if not a.startswith('_')]}")
            except Exception as e:
                print(f"  FAILED: {type(e).__name__}: {e}")
                ok = False
            continue
        print(f"== scripted drive: {arm}")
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
    print("SMOKE", "OK" if ok else "FAILED")
    return 0 if ok else 1


def median(values):
    s = sorted(values)
    n = len(s)
    return s[n // 2] if n % 2 else (s[n // 2 - 1] + s[n // 2]) / 2


def run(key, config):
    proxy = CountingProxy(key) if "browser-use" in config["arms"] else None
    for arm in config["arms"]:
        if arm == "browser-use":
            continue
        print(f"== warmup {arm}", flush=True)
        mcp = Mcp(arm)
        try:
            print(f"  {len(mcp.tools())} tools")
            text = mcp.tool_call(NAV_TOOL[arm], {"url": "https://example.com"})
            print(f"  navigate example.com: {len(text)} chars")
        finally:
            mcp.close()
    records = []
    spent = 0.0
    for arm in config["arms"]:
        for rep in range(1, config["reps"] + 1):
            for task_id in config["tasks"]:
                if spent > SPEND_CAP:
                    print(f"SPEND CAP ${SPEND_CAP} reached at ${spent:.4f}; stopping")
                    break
                print(f"== run {arm} {task_id} rep{rep}", flush=True)
                if arm == "browser-use":
                    rec = run_one_browser_use(key, config["model"],
                                              task_id, rep, proxy)
                else:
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
