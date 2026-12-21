#!/usr/bin/env python3
"""WebArena-Verified Hard, navigera over MCP, one driver model.

Same neutral ground as webarena_run.py — ServiceNow's tasks, sites and
deterministic evaluators, site containers recreated per task, the
recording proxy capturing the HAR — with the agent loop swapped: the
model gets navigera's MCP tools verbatim from tools/list (the binary
built from this tree, `navigera mcp` over stdio) instead of a shell.
No skill text: the tool descriptions are the guide, as in
bench/mcp-token-eval.

Tasks come from sonnet_tasks.json: all 233 CI-runnable Hard tasks in
one pre-registered order (proportional interleaving by primary site,
spread within site), so any prefix a spend cap can afford is a
stratified subset, labeled as such — never a full benchmark unless
all 233 ran. Wikipedia/Map tasks (25) cannot run on hosted runners.

Modes (bench/webarena/sonnet_config.json):
  smoke  no model spend: key headroom, grader/response controls,
         task->origin map for the whole list, evaluator probe, and a
         scripted MCP drive against a real site container.
  run    the paid slice (offset/count of the list) under a per-slice
         spend cap, sequentially. max_tokens caps the in-flight
         credit reservation on the shared key; 402/429 back off and
         retry, and a task killed by them is infrastructure, excluded
         from the score and counted separately. Prompt caching is on
         (top-level cache_control, Anthropic via OpenRouter); cached
         and cache-write tokens are recorded per task.

Key: OPENROUTER_API_KEY in the environment (the repo's `main`
environment in CI). Docker must be available.
"""
import json
import os
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import webarena_run as wa  # noqa: E402  sites, proxy, evaluator, response parsing

API = "https://openrouter.ai/api/v1/chat/completions"
KEY_URL = "https://openrouter.ai/api/v1/auth/key"
RESULT_CAP = 200_000   # chars of one tool result handed to the model
RUN_TIMEOUT = 900      # seconds per task, as in the pilot
MAX_TOKENS = 4096      # caps the in-flight credit reservation

SYSTEM = ("You are a browsing agent. Use the provided browser tools for "
          "every interaction with the websites. Do not fetch the websites "
          "by any other means.")

PROMPT = """The task is on these websites:
{sites_block}
{auth_block}
Task: {task}

Tasks fall into one of three categories based on the main objective: RETRIEVE (retrieving data is the main objective), MUTATE (creating, updating, or deleting data/state is the main objective), NAVIGATE (navigating to show a specific page or search result is the main objective).

When you are done, end your reply with the result as a single JSON object in exactly this form:
{{"task_type": "RETRIEVE|MUTATE|NAVIGATE", "status": "SUCCESS|NOT_FOUND_ERROR|ACTION_NOT_ALLOWED_ERROR|PERMISSION_DENIED_ERROR|DATA_VALIDATION_ERROR|UNKNOWN_ERROR", "retrieved_data": <a list of the retrieved items for RETRIEVE tasks (a list even for a single item), otherwise null>, "error_details": null}}
Use an error status instead of SUCCESS, with a short error_details explanation, when the objective cannot be achieved for that reason (the target does not exist, the platform does not allow the action, you lack permission, or the required input is invalid)."""


def nv_bin() -> str:
    env = os.environ.get("NAVIGERA_BIN")
    if env:
        return env
    return str(HERE.parent.parent / "target" / "release" / "navigera")


def key_headroom(key: str) -> dict:
    req = urllib.request.Request(KEY_URL)
    req.add_header("Authorization", f"Bearer {key}")
    with urllib.request.urlopen(req, timeout=30) as r:
        info = json.loads(r.read().decode()).get("data") or {}
    print(f"  usage=${info.get('usage')} limit={info.get('limit')} "
          f"limit_remaining={info.get('limit_remaining')} "
          f"is_free_tier={info.get('is_free_tier')}", flush=True)
    return info


# ---------------------------------------------------------------- MCP client

class Mcp:
    def __init__(self):
        self.proc = subprocess.Popen(
            [nv_bin(), "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True, encoding="utf-8",
            errors="replace", env=dict(os.environ))
        self.next_id = 0
        self.stderr_tail = []
        threading.Thread(target=self._drain, daemon=True).start()
        self.call("initialize", {
            "protocolVersion": "2025-03-26", "capabilities": {},
            "clientInfo": {"name": "webarena-mcp-eval", "version": "1.0"}})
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
                raise RuntimeError(f"navigera MCP server closed stdout; "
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
                raise RuntimeError(f"{method} error: {msg['error']}")
            return msg.get("result") or {}
        raise RuntimeError(f"{method} timed out after {timeout}s")

    def tools(self):
        return self.call("tools/list", {}).get("tools") or []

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
    """One model call; returns (response, attempts, credit_retries).
    402 is in-flight budget contention on the shared key: wait for
    concurrent requests to settle, then retry. A rate limit or a
    credit refusal is not an answer."""
    body = {"model": model, "messages": messages, "tools": tools,
            "tool_choice": "auto", "max_tokens": MAX_TOKENS,
            "cache_control": {"type": "ephemeral"},
            "usage": {"include": True}}
    data = json.dumps(body).encode()
    last = None
    credit_retries = 0
    for attempt in range(7):
        req = urllib.request.Request(API, data=data, method="POST")
        req.add_header("Content-Type", "application/json")
        req.add_header("Authorization", f"Bearer {key}")
        try:
            with urllib.request.urlopen(req, timeout=300) as r:
                return json.loads(r.read().decode()), attempt + 1, credit_retries
        except urllib.error.HTTPError as e:
            detail = e.read().decode("utf-8", "replace")[:300]
            last = f"HTTP {e.code}: {detail}"
            if e.code == 402:
                credit_retries += 1
                time.sleep(45 * (attempt + 1))
                continue
            if e.code not in (429, 500, 502, 503, 504):
                break
        except Exception as e:
            last = f"{type(e).__name__}: {e}"
        time.sleep(5 * (attempt + 1))
    raise RuntimeError(last or "request failed")


def redact(args):
    out = {}
    for k, v in (args or {}).items():
        out[k] = "***" if "password" in k.lower() else str(v)[:300]
    return out


def run_agent(key, model, prompt, max_turns):
    mcp = Mcp()
    started = time.time()
    try:
        tools = openai_tools(mcp.tools())
        messages = [{"role": "system", "content": SYSTEM},
                    {"role": "user", "content": prompt}]
        turns = attempts = credit_retries = 0
        tokens_in = tokens_out = tokens_cached = tokens_cache_write = 0
        cost, cost_seen = 0.0, False
        text_parts, calls, errors = [], [], []
        timed_out = False
        while turns < max_turns:
            if time.time() - started > RUN_TIMEOUT:
                timed_out = True
                break
            try:
                resp, n, cr = chat(key, model, messages, tools)
            except RuntimeError as e:
                errors.append(str(e))
                break
            attempts += n
            credit_retries += cr
            turns += 1
            usage = resp.get("usage") or {}
            details = usage.get("prompt_tokens_details") or {}
            tokens_in += usage.get("prompt_tokens") or 0
            tokens_out += usage.get("completion_tokens") or 0
            tokens_cached += details.get("cached_tokens") or 0
            tokens_cache_write += details.get("cache_write_tokens") or 0
            if usage.get("cost") is not None:
                cost += usage["cost"]
                cost_seen = True
            choices = resp.get("choices") or []
            if not choices:
                errors.append("response had no choices")
                break
            msg = choices[0].get("message") or {}
            messages.append(msg)
            if msg.get("content"):
                text_parts.append(msg["content"])
            tool_calls = msg.get("tool_calls") or []
            if not tool_calls:
                break  # a plain reply ends the run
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
                calls.append({"tool": name, "args": redact(args),
                              "result_chars": len(text), "truncated": truncated,
                              "seconds": round(time.time() - t0, 2)})
                if truncated:
                    text = text[:RESULT_CAP] + "\n[result truncated]"
                messages.append({"role": "tool", "tool_call_id": tc.get("id"),
                                 "content": text})
        return {
            "tool_count": len(tools), "tools_bytes": len(json.dumps(tools)),
            "exit": 0 if not errors else 1, "timed_out": timed_out,
            "wall_s": round(time.time() - started, 1),
            "text": "".join(text_parts), "tool_calls": calls,
            "requests": turns, "api_attempts": attempts,
            "credit_retries": credit_retries,
            "tokens_in": tokens_in, "tokens_out": tokens_out,
            "tokens_cached": tokens_cached,
            "tokens_cache_write": tokens_cache_write,
            "tokens_total": tokens_in + tokens_out,
            "cost_usd": round(cost, 6) if cost_seen else None,
            "errors": errors[-3:],
            "turn_cap_hit": turns >= max_turns and not errors and not timed_out,
        }
    finally:
        mcp.close()


# ---------------------------------------------------------------- smoke

def response_controls():
    good = ('done {"task_type": "RETRIEVE", "status": "SUCCESS", '
            '"retrieved_data": [6], "error_details": null}')
    checks = [
        ("response parses", (wa.extract_response(good) or {}).get("retrieved_data") == [6]),
        ("no JSON -> None", wa.extract_response("I could not find it") is None),
        ("JSON without task_type -> None",
         wa.extract_response('{"status": "SUCCESS"}') is None),
        ("last object wins",
         (wa.extract_response(good + ' {"task_type": "MUTATE", "status": "SUCCESS",'
                                     ' "retrieved_data": null}') or {})
         .get("task_type") == "MUTATE"),
    ]
    for name, ok in checks:
        print(f"  control {name}: {'ok' if ok else 'FAILED'}")
    return all(ok for _, ok in checks)


def origin_map(tasks, evaluator):
    """Every task's start URLs resolve to a canonical localhost origin;
    no placeholder survives, no task points off-box."""
    ok = True
    counts = {}
    for entry in tasks:
        counts[entry["primary_site"]] = counts.get(entry["primary_site"], 0) + 1
        task = evaluator.get_task(entry["task_id"])
        sites = [wa.site_name(s) for s in task.sites]
        if sites != entry["sites"]:
            print(f"  task {entry['task_id']}: sites {sites} != list {entry['sites']}")
            ok = False
        for url in task.start_urls or []:
            resolved = wa.resolve_url(url)
            if "__" in resolved or not resolved.startswith("http://localhost:"):
                print(f"  task {entry['task_id']}: start {url} -> {resolved}")
                ok = False
    print(f"  {len(tasks)} tasks by primary site: {counts}")
    for entry in tasks[:8]:
        task = evaluator.get_task(entry["task_id"])
        starts = [wa.resolve_url(u) for u in task.start_urls or []]
        print(f"  task {entry['task_id']} ({entry['primary_site']}) -> {starts}")
    return ok


def smoke(key, config, tasks):
    ok = True
    print("== key headroom (no spend)")
    key_headroom(key)
    print("== navigera binary")
    rc, out = wa.sh([nv_bin(), "--version"], timeout=30)
    print(f"  {nv_bin()} --version -> rc={rc} {out.strip()[:120]}")
    ok = ok and rc == 0
    print("== response controls")
    ok = response_controls() and ok
    print("== task -> origin map (whole list)")
    evaluator = wa.make_evaluator()
    ok = origin_map(tasks, evaluator) and ok
    print("== scripted MCP drive against a real site container (reddit)")
    sites = wa.SiteManager()
    proxies = []
    try:
        setup_s = sites.recreate("reddit")
        print(f"  reddit container ready in {setup_s:.0f}s")
        import tempfile
        entries = Path(tempfile.mkdtemp()) / "trace-reddit.jsonl"
        proxies.append(wa.start_proxy("reddit", entries))
        time.sleep(1)
        mcp = Mcp()
        try:
            tools = mcp.tools()
            print(f"  tools/list: {len(tools)} tools, "
                  f"{len(json.dumps(tools))} bytes: {[t['name'] for t in tools]}")
            text = mcp.tool_call("browser_navigate", {"url": wa.base("reddit")})
            print(f"  navigate {wa.base('reddit')}: {len(text)} chars, "
                  f"head: {text[:200]!r}")
            snap = mcp.tool_call("browser_snapshot", {})
            print(f"  snapshot: {len(snap)} chars, head: {snap[:200]!r}")
            if text.startswith("ERROR") or snap.startswith("ERROR") or not snap.strip():
                ok = False
        finally:
            mcp.close()
    finally:
        for p in proxies:
            p.terminate()
        sites.drop("reddit")
    print("SMOKE", "OK" if ok else "FAILED")
    return 0 if ok else 1


# ---------------------------------------------------------------- run

def render(model, runs, planned):
    done = runs
    scored = [r for r in done if not r.get("infra")]
    passed = sum(1 for r in scored if r["ok"])
    cost = sum(r["cost_usd"] for r in done if r.get("cost_usd") is not None)
    lines = [f"### WebArena-Verified Hard — navigera MCP × {model}", "",
             f"Passed {passed}/{len(scored)} scored tasks "
             f"({len(done) - len(scored)} infra, {planned - len(done)} not run). "
             f"Totals: {sum(r.get('requests') or 0 for r in done)} turns, "
             f"{sum(r.get('tokens_total') or 0 for r in done)} tokens "
             f"({sum(r.get('tokens_cached') or 0 for r in done)} cached), "
             f"${cost:.4f}, {sum(r.get('wall_s') or 0 for r in done):.0f}s agent wall, "
             f"{sum(r.get('setup_s') or 0 for r in done):.0f}s site setup.", "",
             "| site | passed |", "|---|---|"]
    for site in wa.SITES:
        rs = [r for r in scored if r["site"] == site]
        if rs:
            lines.append(f"| {site} | {sum(1 for r in rs if r['ok'])}/{len(rs)} |")
    fails = [r for r in done if not r["ok"]]
    if fails:
        lines += ["", "Failures:"]
        for r in fails:
            lines.append(f"- task {r['task_id']} ({r['site']}): "
                         + ("infra — " if r.get("infra") else "")
                         + "; ".join(r.get("why", []))[:300])
    return "\n".join(lines) + "\n"


def run(key, config, tasks):
    model = config["model"]
    offset, count = config.get("offset", 0), config.get("count", 8)
    max_spend = config.get("max_spend", 25.0)
    max_turns = config.get("max_turns", 40)
    deadline_minutes = config.get("deadline_minutes", 150)
    slice_tasks = tasks[offset:offset + count]
    out = HERE / "out"
    out.mkdir(parents=True, exist_ok=True)
    print("== key headroom before spend")
    key_headroom(key)
    rc, ver = wa.sh([nv_bin(), "--version"], timeout=30)
    print(f"navigera: {ver.strip()[:120]} (rc={rc})", flush=True)
    evaluator = wa.make_evaluator()
    print(f"evaluator ready; slice offset={offset} count={len(slice_tasks)} "
          f"max_spend=${max_spend} max_turns={max_turns}", flush=True)

    last_use = {}
    for i, t in enumerate(slice_tasks):
        for s in t["sites"]:
            last_use[s] = i
    sites = wa.SiteManager()
    started = time.time()
    runs, spent = [], 0.0
    for i, entry in enumerate(slice_tasks):
        tid = entry["task_id"]
        if spent >= max_spend:
            print(f"spend cap ${max_spend:.2f} reached (${spent:.4f}); stopping",
                  flush=True)
            break
        if time.time() - started > deadline_minutes * 60:
            print(f"deadline {deadline_minutes} min reached; stopping", flush=True)
            break
        task = evaluator.get_task(tid)
        task_sites = [wa.site_name(s) for s in task.sites]
        start_urls = [wa.resolve_url(u) for u in (task.start_urls or [])] or \
                     [wa.base(task_sites[0])]
        rec = {"tool": "navigera-mcp", "model": model, "task_id": tid,
               "site": entry["primary_site"], "sites": task_sites,
               "intent": task.intent, "mode": "mcp", "agent": "openrouter"}
        taskdir = out / f"task-{tid}"
        taskdir.mkdir(exist_ok=True)
        proxies, setup_s = [], 0.0
        try:
            for s in task_sites:
                setup_s += sites.recreate(s)
            rec["setup_s"] = round(setup_s, 1)
            for s in task_sites:
                proxies.append(wa.start_proxy(s, taskdir / f"trace-{s}.jsonl"))
            time.sleep(1)
            sites_block = "\n".join(
                f"- {wa.base(s)} — {wa.SITES[s]['label']}" +
                (f" (start: {', '.join(u for u in start_urls if u.startswith(wa.base(s)))})"
                 if any(u.startswith(wa.base(s)) for u in start_urls) else "")
                for s in task_sites)
            auth_block = "\n".join(f"- {wa.SITES[s]['label']}: {wa.SITES[s]['auth']}"
                                   for s in task_sites) + "\n"
            prompt = PROMPT.format(sites_block=sites_block, auth_block=auth_block,
                                   task=task.intent)
            res = run_agent(key, model, prompt, max_turns)
            for p in proxies:
                p.terminate()
            proxies = []
            har, n_entries = wa.assemble_har(taskdir, task_sites)
            rec["trace_entries"] = n_entries
            response = wa.extract_response(res["text"])
            if response is not None:
                (taskdir / "agent_response.json").write_text(json.dumps(response, indent=1))
                agent_response = response
            else:
                (taskdir / "agent_response.raw.txt").write_text(res["text"][-4000:])
                agent_response = res["text"]
            result = evaluator.evaluate_task(task_id=tid, agent_response=agent_response,
                                             network_trace=har)
            try:
                (taskdir / "eval_result.json").write_text(
                    json.dumps(result.model_dump(mode="json"), indent=1))
            except Exception:
                pass
            verdicts = [{"evaluator": getattr(v, "evaluator_name", "?"),
                         "status": str(getattr(v, "status", "")),
                         "score": getattr(v, "score", None),
                         "error": (getattr(v, "error_msg", None) or "")[:200]}
                        for v in (result.evaluators_results or [])]
            status = str(getattr(result.status, "value", result.status)).lower()
            score = result.score
            ok = status == "success" and score is not None and score >= 1.0
            why = [f"{v['evaluator']}: {v['status']} score={v['score']}"
                   + (f" — {v['error']}" if v["error"] else "")
                   for v in verdicts if v["status"] != "success"]
            if status == "error" and getattr(result, "error_msg", None):
                why.append(f"evaluator error: {result.error_msg}"[:240])
            # Credit/rate-limit death or a dead MCP server is
            # infrastructure, not a task result — whenever it lands.
            infra = any(any(s in e for s in ("HTTP 402", "HTTP 429", "closed stdout"))
                        for e in res.get("errors", []))
            if res.get("errors"):
                why += res["errors"]
            rec.update(res)
            rec.pop("text", None)
            rec.update({"ok": ok, "score": score, "eval_status": status,
                        "verdicts": verdicts, "why": why, "infra": infra,
                        "agent_status": (response or {}).get("status"),
                        "answer": json.dumps(response)[:300] if response
                                  else res["text"][-300:]})
            if res.get("cost_usd"):
                spent += res["cost_usd"]
        except Exception as e:
            for p in proxies:
                p.terminate()
            rec.update({"ok": False, "infra": True,
                        "why": [f"harness: {type(e).__name__}: {e}"],
                        "setup_s": round(setup_s, 1)})
        runs.append(rec)
        status = "PASS" if rec["ok"] else ("INFRA " if rec.get("infra") else "FAIL ") + \
            "; ".join(rec.get("why", []))[:220]
        print(f"[{i + 1}/{len(slice_tasks)}] task {tid} ({rec['site']}): {status} "
              f"(turns={rec.get('requests')}, tokens={rec.get('tokens_total')}, "
              f"cached={rec.get('tokens_cached')}, cost={rec.get('cost_usd')}, "
              f"spent=${spent:.4f}, wall={rec.get('wall_s')}s, "
              f"setup={rec.get('setup_s')}s)", flush=True)
        with (out / "runs.jsonl").open("a") as f:
            f.write(json.dumps(rec) + "\n")
        for s in task_sites:
            if last_use.get(s) == i:
                sites.drop(s)

    table = render(model, runs, len(slice_tasks))
    (out / "table.md").write_text(table)
    (out / "summary.json").write_text(json.dumps(
        {"suite": "webarena-verified-hard", "tool": "navigera-mcp",
         "model": model, "offset": offset, "count": count,
         "max_spend": max_spend, "spent_usd": round(spent, 6),
         "runs": runs}, indent=1))
    summary_file = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary_file:
        with open(summary_file, "a", encoding="utf-8") as f:
            f.write(table)
    print(table)
    print("== key headroom after spend")
    try:
        key_headroom(key)
    except Exception as e:
        print(f"  headroom check failed: {e}")
    return 0


def main():
    config = json.loads((HERE / "sonnet_config.json").read_text())
    print("config:", json.dumps(config), flush=True)
    key = os.environ.get("OPENROUTER_API_KEY")
    if not key:
        print("OPENROUTER_API_KEY not set")
        return 2
    tasks = json.loads((HERE / "sonnet_tasks.json").read_text())["tasks"]
    if config["mode"] == "smoke":
        return smoke(key, config, tasks)
    return run(key, config, tasks)


if __name__ == "__main__":
    sys.exit(main())
