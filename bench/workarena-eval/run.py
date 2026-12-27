#!/usr/bin/env python3
"""WorkArena L1 run over navigera MCP.

WorkArena (Drouin et al., ICML 2024) L1 is 33 atomic ServiceNow
tasks. Each episode: the WorkArena task object sets up state on a
pooled ServiceNow instance (gated HF dataset
ServiceNow/WorkArena-Instances) and logs a Playwright page in as a
fresh task user; navigera MCP attaches to that exact tab over CDP
(--attach ws://.../devtools/page/<id>) and the driver model acts
through navigera tools; grading is the task's own validate(page,
chat_messages) on that same page, before teardown. Chat-answer
tasks (knowledge/dashboard) get the model's final text as the
assistant chat message.

Modes (bench/workarena-eval/config.json):
  smoke  no model spend: key headroom, instance pool fetch, one form
         task (scripted navigera snapshot on the attached tab,
         no-op validate must be 0, oracle cheat validate must be 1),
         one knowledge task (wrong answer 0, cheat answer 1).
  run    paid episodes: 33 L1 tasks x seeds, category-interleaved
         order, bounded concurrency, 15 model turns per episode,
         per-episode and per-dispatch spend caps.

Keys: DEEPINFRA_API_KEY and HUGGING_FACE_HUB_TOKEN in environment.
Driver: deepseek-ai/DeepSeek-V4.1-Flash-1214 via DeepInfra.
Instance URLs and credentials are never written to results.
"""
import collections
import concurrent.futures
import hashlib
import json
import os
import shutil
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
API = "https://api.deepinfra.com/v1/openai/chat/completions"
MODEL = "deepseek-ai/DeepSeek-V4.1-Flash-1214"
# DeepInfra list prices verified 2026-12-26, USD per 1M tokens.
PRICE_IN, PRICE_CACHED, PRICE_OUT = 0.098, 0.00294, 0.294
RESULT_CAP = 30_000
KEEP_FULL_RESULTS = 6

SYSTEM = """You are a web agent operating a ServiceNow instance through browser tools. You are already logged in and on the task's start page.

Complete the task in the user message exactly as specified. The first user message includes a snapshot of the start page; act on its element refs immediately. Do not navigate away, check history, or expand the tool list. Batch independent actions in one turn: fill all form fields whose refs you already have in a single turn with parallel tool calls. Re-snapshot only after navigation, submission, or when refs go stale. ServiceNow pages often put content in iframes; the snapshot covers them. Fill every required field with the exact values given, including reference fields (type the value, then click the matching suggestion). Submit/save/order as the task requires and wait for confirmation before finishing.

You have at most 15 turns; budget them so the submission happens by turn 12. When the task is complete, reply with a short summary and no tool calls. If the task asks a question (knowledge base, dashboard, chart), end your reply with exactly one line:
The final answer is: ANSWER
with the concise answer. If you cannot complete the task, say so plainly instead of guessing.
"""

# ------------------------------------------------------------------ MCP
# Same client as bench/assistantbench-eval/run.py.

class Mcp:
    def __init__(self, command, env=None):
        self.proc = subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True, encoding="utf-8",
            errors="replace", env=env)
        self.next_id = 0
        self.stderr_tail = []
        threading.Thread(target=self._drain, daemon=True).start()
        init = self.call("initialize", {
            "protocolVersion": "2025-03-26", "capabilities": {},
            "clientInfo": {"name": "workarena-eval", "version": "1.0"}})
        self.server_info = init.get("serverInfo") or {}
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
        self._send({"jsonrpc": "2.0", "id": rid,
                    "method": method, "params": params})
        deadline = time.time() + timeout
        while time.time() < deadline:
            line = self.proc.stdout.readline()
            if not line:
                raise RuntimeError(
                    f"MCP server closed stdout; stderr: {self.stderr_tail[-5:]}")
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
                raise RuntimeError(f"{method} error: {msg['error']}")
            return msg.get("result") or {}
        raise RuntimeError(f"{method} timed out after {timeout}s")

    def tools(self):
        return self.call("tools/list", {}).get("tools") or []

    def tool_call(self, name, arguments):
        result = self.call("tools/call",
                           {"name": name, "arguments": arguments})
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
        schema = dict(t.get("inputSchema") or
                      {"type": "object", "properties": {}})
        schema.pop("$schema", None)
        schema.setdefault("type", "object")
        schema.setdefault("properties", {})
        tools.append({"type": "function", "function": {
            "name": t["name"],
            "description": t.get("description", ""),
            "parameters": schema}})
    return tools

# -------------------------------------------------------------- model loop

def chat(key, messages, tools):
    body = {"model": MODEL, "messages": messages, "tools": tools,
            "tool_choice": "auto", "max_tokens": 8192}
    data = json.dumps(body).encode()
    last = None
    for attempt in range(8):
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
                time.sleep(45 * (attempt + 1))
                continue
            if e.code not in (429, 500, 502, 503, 504):
                break
        except Exception as e:
            last = f"{type(e).__name__}: {e}"
        time.sleep(5 * (attempt + 1))
    raise RuntimeError(last or "request failed")


def prune_history(messages):
    tool_idx = [i for i, m in enumerate(messages) if m.get("role") == "tool"]
    for i in tool_idx[:-KEEP_FULL_RESULTS]:
        content = messages[i].get("content") or ""
        if len(content) > 2000 and not content.startswith("[earlier"):
            messages[i] = dict(messages[i], content=(
                f"[earlier tool result omitted, {len(content)} chars]"))


class Spend:
    def __init__(self, cap):
        self.cap = cap
        self.spent = 0.0
        self.lock = threading.Lock()

    def add(self, amount):
        with self.lock:
            self.spent += amount
            return self.spent

    def exhausted(self):
        with self.lock:
            return self.spent >= self.cap

# ------------------------------------------------------------- WorkArena

def load_workarena():
    if os.environ.get("HUGGING_FACE_HUB_TOKEN") and \
            not os.environ.get("HF_TOKEN"):
        os.environ["HF_TOKEN"] = os.environ["HUGGING_FACE_HUB_TOKEN"]
    from browsergym.workarena import ATOMIC_TASKS, TASK_CATEGORY_MAP
    from browsergym.workarena.instance import SNowInstance, fetch_instances
    classes = {t.get_task_id(): t for t in ATOMIC_TASKS}
    tasks = []
    for task_id, category in TASK_CATEGORY_MAP.items():
        if task_id not in classes:
            raise RuntimeError(f"L1 task {task_id} not in ATOMIC_TASKS")
        tasks.append({"id": task_id, "category": category,
                      "cls": classes[task_id]})
    return tasks, SNowInstance, fetch_instances


def interleaved(tasks):
    """Round-robin across categories so any prefix is stratified."""
    by_cat = collections.defaultdict(list)
    for t in tasks:
        by_cat[t["category"]].append(t)
    out = []
    while any(by_cat.values()):
        for cat in sorted(by_cat):
            if by_cat[cat]:
                out.append(by_cat[cat].pop(0))
    return out


class ChromeSlot:
    """One headless Chrome with a CDP port; Playwright + navigera share it."""

    def __init__(self, slot):
        self.slot = slot
        self.port = 9300 + slot
        self.profile = f"/tmp/wa-chrome-{slot}"
        shutil.rmtree(self.profile, ignore_errors=True)
        chrome = os.environ.get("CHROME_BIN") or shutil.which("google-chrome") \
            or shutil.which("chromium") or shutil.which("chromium-browser")
        if not chrome:
            raise RuntimeError("no Chrome binary found")
        self.proc = subprocess.Popen(
            [chrome, "--headless=new", "--no-sandbox", "--disable-gpu",
             "--disable-dev-shm-usage", "--window-size=1280,720",
             f"--remote-debugging-port={self.port}",
             f"--user-data-dir={self.profile}", "about:blank"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        deadline = time.time() + 60
        while time.time() < deadline:
            try:
                self.targets()
                break
            except Exception:
                time.sleep(0.5)
        else:
            raise RuntimeError(f"Chrome CDP port {self.port} never came up")
        from playwright.sync_api import sync_playwright
        self._pw = sync_playwright().start()
        self.browser = self._pw.chromium.connect_over_cdp(
            f"http://127.0.0.1:{self.port}")
        self.context = self.browser.contexts[0] \
            if self.browser.contexts else self.browser.new_context(
                viewport={"width": 1280, "height": 720})

    def targets(self):
        with urllib.request.urlopen(
                f"http://127.0.0.1:{self.port}/json/list", timeout=10) as r:
            return json.loads(r.read().decode())

    def page_ws_url(self, page):
        pages = [t for t in self.targets() if t.get("type") == "page"]
        for t in pages:
            if t.get("url") == page.url:
                return t["webSocketDebuggerUrl"]
        if len(pages) == 1:
            return pages[0]["webSocketDebuggerUrl"]
        # Fall back: the page target whose URL shares the instance host.
        host = page.url.split("/")[2] if "://" in page.url else ""
        for t in pages:
            if host and host in t.get("url", ""):
                return t["webSocketDebuggerUrl"]
        raise RuntimeError(
            f"no CDP target matches page url path "
            f"{page.url.split('?')[0].split('/')[-1]} among {len(pages)} pages")

    def new_page(self):
        return self.context.new_page()

    def close(self):
        try:
            self.browser.close()
        except Exception:
            pass
        try:
            self._pw.stop()
        except Exception:
            pass
        self.proc.terminate()
        try:
            self.proc.wait(timeout=10)
        except Exception:
            self.proc.kill()
        shutil.rmtree(self.profile, ignore_errors=True)


def navigera_mcp(ws_url):
    cmd = ["navigera", "mcp", "--attach", ws_url] \
        if shutil.which("navigera") else \
        ["npx", "-y", "navigera@0.23.0", "mcp", "--attach", ws_url]
    return Mcp(cmd)


def setup_episode(slot, task_def, seed, instance_entry, SNowInstance):
    instance = SNowInstance(
        snow_url=instance_entry["url"],
        snow_credentials=("admin", instance_entry["password"]))
    task = task_def["cls"](seed=seed, instance=instance)
    page = slot.new_page()
    goal, _info = task.setup(page)
    return task, page, goal


def validate_episode(task, page, final_text):
    chat_messages = [{"role": "assistant", "message": final_text or ""}]
    reward, done, message, info = task.validate(page, chat_messages)
    return reward, done, message, (info or {}).get("message", "")


def teardown_episode(task, page):
    errors = []
    try:
        task.teardown()
    except Exception as e:
        errors.append(f"task teardown: {type(e).__name__}: {e}")
    try:
        page.close()
    except Exception as e:
        errors.append(f"page close: {type(e).__name__}: {e}")
    return errors

# ---------------------------------------------------------------- episodes

def run_episode(key, slot, task_def, seed, instance_entry, SNowInstance,
                config, spend):
    max_turns = int(config.get("max_turns", 15))
    timeout = int(config.get("episode_timeout_s", 900))
    cost_cap = float(config.get("per_episode_cost_cap_usd", 1.0))
    record = {"id": task_def["id"], "category": task_def["category"],
              "seed": seed, "model": MODEL,
              "instance_ref": hashlib.sha256(
                  instance_entry["url"].encode()).hexdigest()[:12]}
    started = time.time()
    task = page = mcp = None
    turns = tokens_in = tokens_out = tokens_cached = 0
    cost = 0.0
    calls = []
    completion = ""
    error = None
    termination = None
    reward = None
    validate_message = ""
    try:
        task, page, goal = setup_episode(
            slot, task_def, seed, instance_entry, SNowInstance)
        record["goal"] = goal
        record["start_path"] = page.url.split("?")[0].split("/", 3)[-1]
        mcp = navigera_mcp(slot.page_ws_url(page))
        record["server_info"] = mcp.server_info
        tools = openai_tools(mcp.tools())
        record["tool_count"] = len(tools)
        initial = mcp.tool_call("browser_snapshot", {})
        record["initial_snapshot_chars"] = len(initial)
        messages = [{"role": "system", "content": SYSTEM},
                    {"role": "user", "content":
                     goal + "\n\nSnapshot of the start page:\n"
                     + initial[:RESULT_CAP]}]
        while turns < max_turns:
            if time.time() - started > timeout:
                termination = "episode_timeout"
                break
            if cost >= cost_cap:
                termination = "per_episode_cost_cap"
                break
            prune_history(messages)
            try:
                resp = chat(key, messages, tools)
            except RuntimeError as e:
                error = str(e)
                termination = "model_error"
                break
            turns += 1
            usage = resp.get("usage") or {}
            tokens_in += usage.get("prompt_tokens") or 0
            tokens_out += usage.get("completion_tokens") or 0
            tokens_cached += (usage.get("prompt_tokens_details") or {}) \
                .get("cached_tokens") or 0
            cached = (usage.get("prompt_tokens_details") or {}) \
                .get("cached_tokens") or 0
            turn_cost = ((usage.get("prompt_tokens") or 0) - cached) \
                * PRICE_IN / 1e6 + cached * PRICE_CACHED / 1e6 \
                + (usage.get("completion_tokens") or 0) * PRICE_OUT / 1e6
            cost += turn_cost
            spend.add(turn_cost)
            choices = resp.get("choices") or []
            if not choices:
                error = "response had no choices"
                termination = "model_error"
                break
            msg = choices[0].get("message") or {}
            messages.append(msg)
            tool_calls = msg.get("tool_calls") or []
            if not tool_calls:
                completion = msg.get("content") or ""
                termination = "answered"
                break
            if msg.get("content"):
                completion = msg["content"]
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
                calls.append({
                    "tool": name, "result_chars": len(text),
                    "truncated": truncated,
                    "seconds": round(time.time() - t0, 2)})
                if truncated:
                    text = text[:RESULT_CAP] + "\n[result truncated]"
                messages.append({"role": "tool",
                                 "tool_call_id": tc.get("id"),
                                 "content": text})
        else:
            termination = "max_turns"
        # Grade on the same page, before MCP/browser teardown.
        reward, _done, _msg, validate_message = validate_episode(
            task, page, completion)
    except Exception as e:
        error = f"{type(e).__name__}: {e}"
        termination = termination or "harness_error"
    finally:
        if task is not None and page is not None:
            record["teardown_errors"] = teardown_episode(task, page)
        if mcp is not None:
            mcp.close()
    infra = reward is None or termination == "model_error"
    record.update({
        "turns": turns, "tool_calls": calls,
        "tool_call_count": len(calls),
        "tokens_in": tokens_in, "tokens_out": tokens_out,
        "tokens_total": tokens_in + tokens_out,
        "tokens_cached": tokens_cached, "cost_usd": round(cost, 6),
        "wall_seconds": round(time.time() - started, 1),
        "completion": completion, "error": error,
        "termination": termination, "reward": reward,
        "validate_message": validate_message,
        "infrastructure_failure": infra,
    })
    return record

# ------------------------------------------------------------------ modes

def key_headroom(key):
    req = urllib.request.Request(KEY_URL)
    req.add_header("Authorization", f"Bearer {key}")
    with urllib.request.urlopen(req, timeout=30) as r:
        data = json.loads(r.read().decode()).get("data") or {}
    return {k: data.get(k) for k in
            ("label", "usage", "limit", "limit_remaining", "is_free_tier")}


def write_results(payload):
    (HERE / "results.json").write_text(json.dumps(payload, indent=1))


def smoke(key, config):
    tasks, SNowInstance, fetch_instances = load_workarena()
    pool = fetch_instances()
    by_id = {t["id"]: t for t in tasks}
    checks = {}
    slot = ChromeSlot(0)
    try:
        # Form task: attach snapshot, no-op control, oracle control.
        form_def = by_id["workarena.servicenow.create-incident"]
        task, page, goal = setup_episode(
            slot, form_def, 42, pool[0], SNowInstance)
        checks["form_goal_head"] = goal[:300]
        checks["form_start_path"] = page.url.split("?")[0].split("/", 3)[-1]
        mcp = navigera_mcp(slot.page_ws_url(page))
        try:
            tools = mcp.tools()
            checks["tool_count"] = len(tools)
            checks["tool_names"] = [t["name"] for t in tools]
            checks["server_info"] = mcp.server_info
            snap = mcp.tool_call("browser_snapshot", {})
            checks["snapshot_chars"] = len(snap)
            checks["snapshot_head"] = snap[:600]
        finally:
            pass  # keep MCP open through validate, as in paid episodes
        reward, _d, _m, msg = validate_episode(task, page, "")
        checks["form_noop_reward"] = reward
        checks["form_noop_message"] = msg
        cheat_messages = []
        task.cheat(page, cheat_messages)
        reward, _d, _m, msg = validate_episode(task, page, "")
        checks["form_cheat_reward"] = reward
        checks["form_cheat_message"] = msg
        checks["form_teardown_errors"] = teardown_episode(task, page)
        mcp.close()

        # Knowledge task: wrong-answer control, oracle control.
        kb_def = by_id["workarena.servicenow.knowledge-base-search"]
        task, page, goal = setup_episode(
            slot, kb_def, 42, pool[0], SNowInstance)
        checks["kb_goal_head"] = goal[:300]
        reward, _d, _m, msg = validate_episode(
            task, page, "The final answer is: definitely-wrong-answer-xyz")
        checks["kb_wrong_reward"] = reward
        cheat_messages = []
        task.cheat(page, cheat_messages)
        answer = cheat_messages[-1]["message"] if cheat_messages else ""
        reward, _d, _m, msg = validate_episode(task, page, answer)
        checks["kb_cheat_reward"] = reward
        checks["kb_teardown_errors"] = teardown_episode(task, page)
    finally:
        slot.close()
    ok = (checks.get("form_noop_reward") == 0
          and checks.get("form_cheat_reward") == 1
          and checks.get("kb_wrong_reward") == 0
          and checks.get("kb_cheat_reward") == 1
          and checks.get("snapshot_chars", 0) > 200)
    payload = {
        "mode": "smoke", "config": config,
        "key_headroom": key_headroom(key) if key else None,
        "l1_task_count": len(tasks),
        "categories": dict(collections.Counter(
            t["category"] for t in tasks)),
        "task_map": [{"id": t["id"], "category": t["category"]}
                     for t in interleaved(tasks)],
        "instance_pool_size": len(pool),
        "checks": checks, "controls_ok": ok, "spent_usd": 0.0,
    }
    write_results(payload)
    print(json.dumps({k: payload[k] for k in (
        "mode", "key_headroom", "l1_task_count", "categories",
        "instance_pool_size", "controls_ok")}, indent=1))
    print(json.dumps(checks, indent=1)[:4000])
    return 0 if ok else 1


def run(key, config):
    tasks, SNowInstance, fetch_instances = load_workarena()
    pool = fetch_instances()
    ordered = interleaved(tasks)
    ids = config.get("ids")
    if ids:
        by_id = {t["id"]: t for t in tasks}
        ordered = [by_id[i] for i in ids]
    seeds = [int(config.get("seed_base", 42)) + r
             for r in range(int(config.get("reps", 1)))]
    episodes = [(t, seed) for seed in seeds for t in ordered]
    start = int(config.get("start", 0))
    count = config.get("count")
    episodes = episodes[start:start + int(count)] if count else episodes[start:]
    cap = float(config.get("spend_cap_usd", 15.0))
    spend = Spend(cap)
    concurrency = max(1, min(int(config.get("concurrency", 3)), len(pool)))
    records = []
    skipped = []
    lock = threading.Lock()
    started = time.time()
    # Playwright's sync API is thread-affine: each worker thread owns
    # its Chrome slot for the whole dispatch.
    slot_local = threading.local()
    slots = []
    slot_counter = [0]
    slot_lock = threading.Lock()

    def take_slot():
        if not hasattr(slot_local, "slot"):
            with slot_lock:
                index = slot_counter[0]
                slot_counter[0] += 1
            slot_local.slot = ChromeSlot(index)
            with slot_lock:
                slots.append(slot_local.slot)
        return slot_local.slot

    def write():
        valid = [r for r in records if not r["infrastructure_failure"]]
        write_results({
            "mode": "run", "config": config,
            "instance_pool_size": len(pool),
            "records": sorted(records,
                              key=lambda r: (r["seed"], r["id"])),
            "skipped_spend_cap": skipped,
            "valid_count": len(valid),
            "infra_excluded_count": len(records) - len(valid),
            "success_count": sum(1 for r in valid if r["reward"] == 1),
            "spent_usd": round(spend.spent, 6),
            "wall_seconds": round(time.time() - started, 1),
        })

    def one(index_episode):
        index, (task_def, seed) = index_episode
        if spend.exhausted():
            with lock:
                skipped.append(f"{task_def['id']}@{seed}")
            return None
        slot = take_slot()
        rec = run_episode(
            key, slot, task_def, seed, pool[index % len(pool)],
            SNowInstance, config, spend)
        with lock:
            records.append(rec)
            write()
        print(f"{rec['id'].split('.')[-1]} seed={seed} "
              f"reward={rec['reward']} turns={rec['turns']} "
              f"calls={rec['tool_call_count']} "
              f"cost=${rec['cost_usd']:.4f} term={rec['termination']} "
              f"spent=${spend.spent:.4f}", flush=True)
        return rec

    try:
        with concurrent.futures.ThreadPoolExecutor(
                max_workers=concurrency) as executor:
            list(executor.map(one, enumerate(episodes)))
    finally:
        for slot in slots:
            slot.close()
    with lock:
        write()
    valid = [r for r in records if not r["infrastructure_failure"]]
    print(f"done: {len(records)} records ({len(valid)} valid, "
          f"{len(records) - len(valid)} infra-excluded), "
          f"{sum(1 for r in valid if r['reward'] == 1)} successes, "
          f"{len(skipped)} skipped, spent ${spend.spent:.4f} of ${cap} cap, "
          f"wall {time.time() - started:.0f}s")
    return 0


def main():
    config = json.loads((HERE / "config.json").read_text())
    key = os.environ.get("DEEPINFRA_API_KEY", "")
    if config.get("mode") == "smoke":
        return smoke(key, config)
    if not key:
        print("DEEPINFRA_API_KEY missing", file=sys.stderr)
        return 1
    if not os.environ.get("HUGGING_FACE_HUB_TOKEN"):
        print("HUGGING_FACE_HUB_TOKEN missing", file=sys.stderr)
        return 1
    return run(key, config)


if __name__ == "__main__":
    sys.exit(main())
