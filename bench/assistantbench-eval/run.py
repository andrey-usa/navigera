#!/usr/bin/env python3
"""AssistantBench run over navigera MCP.

AssistantBench (Yoran et al., EMNLP 2024) has 214 live-web tasks:
33 dev tasks with public answers and 181 test tasks whose answers are
withheld and scored only through the project leaderboard. This harness
runs tasks from either split with one driver model over the navigera
MCP server, grades dev answers locally with the paper metric (string
token F1, order-of-magnitude numeric score, list/dict composition, as
implemented by inspect_evals' assistant_bench scorer), and records
test answers as ungraded predictions.

Modes (bench/assistantbench-eval/config.json):
  smoke  no model spend: key headroom, grader controls (wrong answers
         must score 0), dataset counts and task map, MCP tools/list,
         one scripted navigate+snapshot.
  run    paid tasks selected by split/start/count or explicit ids,
         bounded concurrency, per-task turn/time/cost caps and a
         per-dispatch spend cap.

Key: OPENROUTER_API_KEY in the environment.
"""
import ast
import collections
import concurrent.futures
import hashlib
import json
import math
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
DATA = {
    "dev": "https://huggingface.co/datasets/AssistantBench/AssistantBench"
           "/resolve/main/assistant_bench_v1.0_dev.jsonl",
    "test": "https://huggingface.co/datasets/AssistantBench/AssistantBench"
            "/resolve/main/assistant_bench_v1.0_test.jsonl",
}
MODEL = "anthropic/claude-sonnet-5"
RESULT_CAP = 40_000       # chars of one tool result handed to the model
KEEP_FULL_RESULTS = 8     # most recent tool results kept verbatim

SYSTEM = """You are a web-browsing agent solving a realistic task on the live web. Today's date is 2026-12-21.

Use the browser tools to find the answer. You have no search API: to search, navigate to a search engine (for example https://html.duckduckgo.com/html/?q=YOUR+QUERY or https://www.bing.com/search?q=YOUR+QUERY) and follow result links. Verify facts on the destination pages, not only in search snippets. Keep brief notes in your replies before tool calls so findings survive in the conversation.

You have at most {max_turns} turns; plan to answer well before the cap. Be economical: prefer one bulk extraction (browser_evaluate returning the page text or links you need) over repeated snapshots, use scoped snapshots instead of full-page ones, do not revisit pages you have already read, and keep a running candidate list in your notes. If a site blocks you or a search is unproductive after two tries, change approach instead of repeating it.

When you have the answer, end with exactly one line of the form:
The final answer is: ANSWER
ANSWER must be concise and machine-readable: a number (digits only, no currency symbol or unit unless the task asks for one), a short string, a JSON list of strings, or a JSON list of objects, whichever the task calls for. For a list, give a JSON list on that single line, e.g. The final answer is: ["Name One", "Name Two"]. Do not add explanation after that line.

If you cannot find the answer after a genuine search, do not guess: end with
The final answer is: ""
"""

# ------------------------------------------------------------------ data

def fetch_tasks(split):
    req = urllib.request.Request(DATA[split],
                                 headers={"User-Agent": "Mozilla/5.0"})
    with urllib.request.urlopen(req, timeout=60) as r:
        text = r.read().decode("utf-8", "replace")
    rows = [json.loads(line) for line in text.splitlines() if line.strip()]
    for row in rows:
        row["_split"] = split
    return rows


def select_tasks(config):
    split = config.get("split", "dev")
    splits = ["dev", "test"] if split == "all" else [split]
    rows = []
    for s in splits:
        rows.extend(fetch_tasks(s))
    ids = config.get("ids")
    if ids:
        by_id = {r["id"]: r for r in rows}
        missing = [i for i in ids if i not in by_id]
        if missing:
            raise RuntimeError(f"unknown task ids: {missing}")
        return [by_id[i] for i in ids], rows
    order = config.get("order", "file")
    if order == "hash":
        # Deterministic pseudo-random order, used for stratified
        # subsets: sort each stratum by sha256(id), then interleave
        # strata proportionally by taking a prefix of the merged
        # round-robin sequence.
        strata = collections.defaultdict(list)
        for r in rows:
            strata[r.get("set") or r["_split"]].append(r)
        for key in strata:
            strata[key].sort(
                key=lambda r: hashlib.sha256(r["id"].encode()).hexdigest())
        merged = []
        keys = sorted(strata)
        total = len(rows)
        taken = collections.Counter()
        while len(merged) < total:
            # pick the stratum furthest below its proportional share
            best = max(keys, key=lambda k: (
                len(strata[k]) / total * (len(merged) + 1) - taken[k]))
            if taken[best] >= len(strata[best]):
                keys.remove(best)
                continue
            merged.append(strata[best][taken[best]])
            taken[best] += 1
        rows = merged
    start = int(config.get("start", 0))
    count = config.get("count")
    if count is None:
        return rows[start:], rows
    return rows[start:start + int(count)], rows

# ---------------------------------------------------------------- grader
# Paper metric (AssistantBench section 3.4), following the
# inspect_evals assistant_bench scorer implementation: strings get
# token F1, numbers get max(0, 1 - log10(max/min)), lists are scored
# as joined-token F1 (dict lists element-wise), dicts average over
# the union of keys with missing keys scoring 0.

def extract_number(s):
    if isinstance(s, (int, float)):
        return float(s)
    s = str(s).replace(",", "").replace(" ", "")
    m = re.search(r"-?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][-+]?\d+)?", s)
    if not m:
        raise ValueError(f"no number in {s!r}")
    return float(m.group())


def parse_numeric_values(data):
    if isinstance(data, dict):
        return {k: parse_numeric_values(v) for k, v in data.items()}
    if isinstance(data, list):
        return [parse_numeric_values(v) for v in data]
    if isinstance(data, str):
        # Only values that start numeric (prices, quantities) parse
        # as numbers; names containing digits stay strings.
        if re.match(r"\s*[$€£]?\s*-?[\d.]", data):
            try:
                return extract_number(data)
            except ValueError:
                return data
        return data
    return data


def parse_and_classify(text):
    text = text.strip()
    if not text:
        return ""
    try:
        return parse_numeric_values(json.loads(text))
    except (json.JSONDecodeError, ValueError):
        pass
    try:
        return parse_numeric_values(ast.literal_eval(text))
    except (ValueError, SyntaxError):
        pass
    if "\n" in text:
        lines = [ln.strip() for ln in text.splitlines() if ln.strip()]
        try:
            return parse_numeric_values([json.loads(ln) for ln in lines])
        except (json.JSONDecodeError, ValueError):
            return lines
    # A bare number, optionally with a currency sign or a short unit
    # ("$55", "1148 sqft"). Strings that merely contain digits (names,
    # URLs) stay strings.
    if re.fullmatch(r"[$€£]?\s*-?[\d,]+(?:\.\d+)?\s*(?:[a-zA-Z%]{1,12})?",
                    text):
        return extract_number(text)
    return text


def token_f1(pred, gold):
    p = collections.Counter(re.findall(r"[a-z0-9]+", pred.lower()))
    g = collections.Counter(re.findall(r"[a-z0-9]+", gold.lower()))
    if not p or not g:
        return 0.0
    overlap = sum((p & g).values())
    if overlap == 0:
        return 0.0
    precision = overlap / sum(p.values())
    recall = overlap / sum(g.values())
    return 2 * precision * recall / (precision + recall)


def number_score(pred, gold):
    if pred == gold:
        return 1.0
    if pred < 0 and gold < 0:
        pred, gold = abs(pred), abs(gold)
    elif pred < 0 or gold < 0:
        diff = abs(abs(pred) - abs(gold))
        pred += diff
        gold += diff
    if min(pred, gold) <= 0:
        return 0.0
    return max(0.0, 1.0 - math.log10(max(pred, gold) / min(pred, gold)))


def dict_score(pred, gold):
    if not pred and not gold:
        return 1.0
    scores = []
    for key in set(pred) | set(gold):
        if key not in pred or key not in gold:
            scores.append(0.0)
        elif isinstance(gold[key], (int, float)) and \
                isinstance(pred[key], (int, float)):
            scores.append(number_score(float(pred[key]), float(gold[key])))
        elif isinstance(gold[key], str) and isinstance(pred[key], str):
            scores.append(token_f1(pred[key], gold[key]))
        elif isinstance(gold[key], dict) and isinstance(pred[key], dict):
            scores.append(dict_score(pred[key], gold[key]))
        elif isinstance(gold[key], list) and isinstance(pred[key], list):
            scores.append(score_answer(pred[key], gold[key]))
        else:
            scores.append(0.0)
    return sum(scores) / len(scores) if scores else 0.0


def score_answer(pred, gold):
    if isinstance(pred, str):
        pred = parse_and_classify(pred)
    if isinstance(gold, str):
        gold = parse_and_classify(gold)
    if isinstance(gold, (int, float)) and isinstance(pred, (int, float)):
        return number_score(float(pred), float(gold))
    if isinstance(gold, str) and isinstance(pred, str):
        return token_f1(pred, gold)
    if isinstance(gold, list) and isinstance(pred, list):
        if all(isinstance(x, str) for x in gold + pred):
            return token_f1(" ".join(pred), " ".join(gold))
        if all(isinstance(x, (int, float)) for x in gold + pred):
            return token_f1(" ".join(map(str, pred)),
                            " ".join(map(str, gold)))
        if all(isinstance(x, dict) for x in gold + pred):
            if not gold and not pred:
                return 1.0
            return sum(dict_score(p, g) for p, g in zip(pred, gold)) / \
                max(len(pred), len(gold))
    if isinstance(gold, dict) and isinstance(pred, dict):
        return dict_score(pred, gold)
    return 0.0


def normalize_text(s):
    return re.sub(r"\s+", " ", str(s).strip().strip('"').lower()).rstrip(".")


def extract_final(completion):
    matches = list(re.finditer(r"The final answer is:\s*(.*)",
                               completion, re.IGNORECASE | re.DOTALL))
    if not matches:
        return None
    answer = matches[-1].group(1).strip()
    answer = re.sub(r"^```(?:json)?\s*|\s*```$", "", answer).strip()
    if answer in ('""', "''"):
        return ""
    return answer


def grade(answer, gold):
    """Return (partial score, exact match, answered)."""
    if answer is None or answer == "":
        return 0.0, False, False
    score = score_answer(answer, gold)
    exact = normalize_text(answer) == normalize_text(gold)
    return score, exact, True


def grader_controls():
    cases = [
        # (label, pred, gold, expected score or None for a range check)
        ("exact string", "CrossFit East River", "CrossFit East River", 1.0),
        ("wrong string", "Planet Fitness", "CrossFit East River", 0.0),
        ("exact number", "1010000", "1010000", 1.0),
        ("number 2x", "200", "100", 1 - math.log10(2)),
        ("number 10x", "1000", "100", 0.0),
        ("number with unit", "$55", "55", 1.0),
        ("list half", '["Alpha Gym", "Beta Gym"]',
         "Alpha Gym\nGamma Gym", 0.75),
        ("digit name exact", "Studio 54", "Studio 54", 1.0),
        ("digit name wrong", "Studio 55", "Studio 54", 0.5),
        ("number with unit word", "1148", "1148 sqft", 1.0),
        ("list exact", '["Alpha Gym", "Beta Gym"]',
         "Beta Gym\nAlpha Gym", 1.0),
        ("dict exact", '{"sender": "USPS", "price (usd)": "41.75"}',
         '{"sender": "USPS", "price (usd)": "41.75"}', 1.0),
        ("dict wrong value", '{"sender": "DHL", "price (usd)": "41.75"}',
         '{"sender": "USPS", "price (usd)": "41.75"}', 0.5),
        ("empty abstain", "", "anything", 0.0),
        ("wrong type", '["a", "b"]', "42", 0.0),
    ]
    results = []
    ok = True
    for label, pred, gold, expected in cases:
        got, _, _ = grade(pred, gold)
        passed = abs(got - expected) < 1e-9
        ok = ok and passed
        results.append({"case": label, "pred": pred, "gold": gold,
                        "score": got, "expected": expected,
                        "passed": passed})
    # Encoded vs plain URL: recorded, not asserted equal; the prompt
    # asks for the answer as found on the page.
    enc, _, _ = grade("https://example.com/a%20b", "https://example.com/a b")
    results.append({"case": "percent-encoded url (recorded)",
                    "score": enc, "passed": True})
    return ok, results

# ------------------------------------------------------------------- MCP

class Mcp:
    def __init__(self, command):
        self.proc = subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True, encoding="utf-8",
            errors="replace")
        self.next_id = 0
        self.stderr_tail = []
        threading.Thread(target=self._drain, daemon=True).start()
        init = self.call("initialize", {
            "protocolVersion": "2025-03-26", "capabilities": {},
            "clientInfo": {"name": "assistantbench-eval", "version": "1.0"}})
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


def mcp_command():
    from shutil import which
    if which("navigera"):
        return ["navigera", "mcp"]
    return ["npx", "-y", "navigera@0.20.0", "mcp"]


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
    # max_tokens caps the in-flight credit reservation on the shared
    # key; observed per-turn outputs are a few hundred tokens.
    body = {"model": MODEL, "messages": messages,
            "max_tokens": 4096, "usage": {"include": True}}
    if tools:
        body["tools"] = tools
        body["tool_choice"] = "auto"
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
                # In-flight budget contention on the shared key.
                time.sleep(45 * (attempt + 1))
                continue
            if e.code not in (429, 500, 502, 503, 504):
                break
        except Exception as e:
            last = f"{type(e).__name__}: {e}"
        time.sleep(5 * (attempt + 1))
    raise RuntimeError(last or "request failed")


def prune_history(messages):
    """Stub out old tool results; page refs in them are stale anyway."""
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


def run_task(key, task, config, spend):
    max_turns = int(config.get("max_turns", 35))
    timeout = int(config.get("task_timeout_s", 900))
    cost_cap = float(config.get("per_task_cost_cap_usd", 0.60))
    record = {
        "id": task["id"], "split": task["_split"],
        "set": task.get("set"), "difficulty": task.get("difficulty"),
        "task": task["task"], "model": MODEL,
    }
    if task["_split"] == "dev":
        record["gold"] = task.get("answer")
        record["gold_url"] = task.get("gold_url")
    started = time.time()
    mcp = None
    turns = tokens_in = tokens_out = tokens_cached = 0
    cost = 0.0
    calls = []
    completion = ""
    error = None
    termination = None
    try:
        mcp = Mcp(mcp_command())
        record["server_info"] = mcp.server_info
        tools = openai_tools(mcp.tools())
        record["tool_count"] = len(tools)
        # Prompt caching: breakpoints on the system prompt, the task,
        # and (rolling) the latest tool result. History is then kept
        # verbatim instead of stubbed, so the cached prefix matches.
        cache = bool(config.get("prompt_cache", True))

        def cached_text(text):
            if not cache:
                return text
            return [{"type": "text", "text": text,
                     "cache_control": {"type": "ephemeral"}}]

        system = SYSTEM.format(max_turns=max_turns)
        messages = [{"role": "system", "content": cached_text(system)},
                    {"role": "user", "content": cached_text(task["task"])}]
        while turns < max_turns:
            if time.time() - started > timeout:
                termination = "task_timeout"
                break
            if cost >= cost_cap:
                termination = "per_task_cost_cap"
                break
            if spend.exhausted():
                termination = "dispatch_spend_cap"
                break
            if cache:
                # Move the rolling breakpoint to the latest message:
                # unwrap previously wrapped tool results, wrap the last.
                for m in messages:
                    if m.get("role") == "tool" and \
                            isinstance(m.get("content"), list):
                        m["content"] = m["content"][0]["text"]
                last = messages[-1]
                if last.get("role") == "tool":
                    last["content"] = cached_text(last["content"])
            else:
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
            turn_cost = usage.get("cost") or 0.0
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
                termination = "answered" if extract_final(completion) \
                    else "no_final_answer"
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
                cap_chars = int(config.get("result_cap_chars", RESULT_CAP))
                truncated = len(text) > cap_chars
                calls.append({
                    "tool": name,
                    "url": str(args.get("url", ""))[:200] or None,
                    "result_chars": len(text), "truncated": truncated,
                    "seconds": round(time.time() - t0, 2)})
                if truncated:
                    text = text[:cap_chars] + "\n[result truncated]"
                messages.append({"role": "tool",
                                 "tool_call_id": tc.get("id"),
                                 "content": text})
        else:
            termination = "max_turns"
        if termination == "max_turns" and not error \
                and not spend.exhausted():
            # One tool-free call so findings gathered by the turn cap
            # still become an answer (or an explicit abstention).
            messages.append({"role": "user", "content": (
                "Turn budget reached. Using only what you have found "
                "so far, give your best-supported answer now, or "
                "abstain if you have no supported candidate. End with "
                "exactly one line: The final answer is: ANSWER "
                "(or an empty string to abstain).")})
            try:
                resp = chat(key, messages, [])
                turns += 1
                usage = resp.get("usage") or {}
                tokens_in += usage.get("prompt_tokens") or 0
                tokens_out += usage.get("completion_tokens") or 0
                tokens_cached += (usage.get("prompt_tokens_details")
                                  or {}).get("cached_tokens") or 0
                turn_cost = usage.get("cost") or 0.0
                cost += turn_cost
                spend.add(turn_cost)
                choices = resp.get("choices") or []
                if choices:
                    completion = (choices[0].get("message") or {}) \
                        .get("content") or ""
                    if extract_final(completion):
                        termination = "max_turns_forced_answer"
            except RuntimeError as e:
                error = str(e)
    except Exception as e:
        error = f"{type(e).__name__}: {e}"
        termination = "harness_error"
    finally:
        if mcp is not None:
            mcp.close()
    answer = extract_final(completion)
    record.update({
        "turns": turns, "tokens_in": tokens_in, "tokens_out": tokens_out,
        "tokens_total": tokens_in + tokens_out,
        "tokens_cached": tokens_cached, "cost_usd": round(cost, 6),
        "wall_seconds": round(time.time() - started, 1),
        "tool_calls": calls, "completion": completion,
        "answer": answer, "error": error, "termination": termination,
    })
    infra = bool(error) and any(s in error for s in (
        "HTTP 402", "HTTP 429", "closed stdout", "MCP server"))
    record["infrastructure_failure"] = infra
    if task["_split"] == "dev":
        score, exact, answered = grade(answer, task.get("answer"))
        record.update({"score": score, "exact_match": exact,
                       "full_credit": score >= 1.0 - 1e-9,
                       "answered": answered})
    else:
        record.update({"score": None, "exact_match": None,
                       "answered": bool(answer)})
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
    ok, controls = grader_controls()
    selected, all_rows = select_tasks(config)
    counts = collections.Counter(
        (r["_split"], r.get("set"), r.get("difficulty")) for r in all_rows)
    task_map = [{"id": r["id"], "split": r["_split"], "set": r.get("set"),
                 "difficulty": r.get("difficulty"),
                 "gold_url": r.get("gold_url")} for r in selected]
    version = subprocess.run(["navigera", "--version"], capture_output=True,
                             text=True, timeout=60)
    mcp = Mcp(mcp_command())
    try:
        tools = mcp.tools()
        nav = mcp.tool_call("browser_navigate",
                            {"url": "https://example.com"})
        snap = mcp.tool_call("browser_snapshot", {})
        server_info = mcp.server_info
    finally:
        mcp.close()
    payload = {
        "mode": "smoke", "config": config,
        "key_headroom": key_headroom(key) if key else None,
        "grader_controls_ok": ok, "grader_controls": controls,
        "dataset_counts": {str(k): v for k, v in sorted(
            counts.items(), key=lambda kv: str(kv[0]))},
        "selected_task_map": task_map,
        "navigera_version_stdout": version.stdout.strip(),
        "server_info": server_info,
        "tool_count": len(tools),
        "tool_names": [t["name"] for t in tools],
        "scripted_navigate_chars": len(nav),
        "scripted_snapshot_chars": len(snap),
        "scripted_snapshot_head": snap[:400],
        "spent_usd": 0.0,
    }
    write_results(payload)
    print(json.dumps({k: payload[k] for k in (
        "mode", "key_headroom", "grader_controls_ok", "dataset_counts",
        "navigera_version_stdout", "server_info", "tool_count")}, indent=1))
    print(f"selected {len(selected)} tasks; "
          f"navigate {len(nav)} chars, snapshot {len(snap)} chars")
    if not ok:
        print("GRADER CONTROLS FAILED", file=sys.stderr)
        return 1
    return 0


def run(key, config):
    ok, controls = grader_controls()
    if not ok:
        print("GRADER CONTROLS FAILED; not dispatching paid tasks",
              file=sys.stderr)
        write_results({"mode": "run", "config": config,
                       "grader_controls": controls, "records": [],
                       "spent_usd": 0.0})
        return 1
    selected, _ = select_tasks(config)
    try:
        headroom_start = key_headroom(key)
    except Exception as e:
        headroom_start = {"error": f"{type(e).__name__}: {e}"}
    cap = float(config.get("spend_cap_usd", 5.0))
    spend = Spend(cap)
    concurrency = int(config.get("concurrency", 4))
    records = []
    skipped = []
    lock = threading.Lock()
    started = time.time()

    def one(task):
        if spend.exhausted():
            with lock:
                skipped.append(task["id"])
            return None
        rec = run_task(key, task, config, spend)
        with lock:
            records.append(rec)
            write_results({
                "mode": "run", "config": config,
                "key_headroom_start": headroom_start,
                "grader_controls_ok": ok,
                "records": sorted(records, key=lambda r: r["id"]),
                "skipped_spend_cap": skipped,
                "spent_usd": round(spend.spent, 6),
                "wall_seconds": round(time.time() - started, 1),
            })
        print(f"{rec['id'][:8]} {rec['split']} turns={rec['turns']} "
              f"cost=${rec['cost_usd']:.4f} score={rec['score']} "
              f"term={rec['termination']} spent=${spend.spent:.4f}",
              flush=True)
        return rec

    with concurrent.futures.ThreadPoolExecutor(
            max_workers=concurrency) as pool:
        list(pool.map(one, selected))
    print(f"done: {len(records)} records, {len(skipped)} skipped, "
          f"spent ${spend.spent:.4f} of ${cap} cap, "
          f"wall {time.time() - started:.0f}s")
    return 0


def main():
    config = json.loads((HERE / "config.json").read_text())
    key = os.environ.get("OPENROUTER_API_KEY", "")
    if config.get("mode") == "smoke":
        return smoke(key, config)
    if not key:
        print("OPENROUTER_API_KEY missing", file=sys.stderr)
        return 1
    return run(key, config)


if __name__ == "__main__":
    sys.exit(main())
