#!/usr/bin/env python3
"""LLM-in-the-loop browser tool bench, v2.

One model drives one browser tool through one function
(`run_shell_command`) on a local site, and each session records
success, model turns, prompt/completion/cached tokens, USD cost and
wall time.

What v2 changes, and why:

- The site is served by this driver, not from files: there is nothing
  on disk for a page to be missing from, and the server records what
  a user's action did (a search run, an order placed). The driver
  checks every page before the first session and stops if one fails.
- Success is judged from the site's recorded state and the model's
  final answer, never from a string appearing in some tool output.
  The table's row count and last value and the catalog's size are
  drawn per session, so no file anywhere holds an answer.
- CLI arms run without a shell, from an empty directory, with no
  secrets in their environment: the first word must be the arm's
  tool, one command per call (a heredoc only for navigera `batch`).
  MCP arms accept only `mcp <tool> <json-args>` lines, as before.
- Every arm starts with its browser open on the home page, except
  nav-user, which starts in the user's own browser on the order form.

Arms:
  nav-default          navigera CLI (compact output, its default)
  nav-batch            navigera CLI; a whole flow may go in one `batch`
  nav-user             navigera CLI in the user's own browser: the driver
                       starts a Chrome with remote debugging on and three
                       tabs (home, price table, the order form current);
                       the agent connects to it and fills the form in
                       that tab (task `form` only; not in the default list)
  nav-help             navigera CLI, no command list in the prompt: the
                       agent learns the commands from `navigera --help`
  agent-browser        agent-browser CLI
  playwright-cli       playwright-cli CLI (-s session)
  playwright-mcp       Playwright MCP server, `mcp <tool> <json>` lines
  chrome-devtools-mcp  Chrome DevTools MCP server, same lines

Provider: SiliconFlow's OpenAI-compatible API, DeepSeek-V4.1-Flash;
key from SILICONFLOW_API_KEY (an Actions secret, never in a file).
List prices $0.15/M input, $0.003/M cached input, $0.60/M output.
One Budget caps total spend for the run.

Usage: python3 bench/llm/llm_bench.py --arms nav-default --reps 3 --out results
Env: SILICONFLOW_API_KEY, NAV_BIN, TOOLS_DIR, CHROME_PATH.
"""
import argparse
import glob
import json
import os
import queue
import statistics
import datetime as dt
from decimal import Decimal
import random
import shlex
import shutil
import subprocess
import socketserver
import sys
import tempfile
import threading
import time
import urllib.request
import zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse


class Server(ThreadingHTTPServer):
    # Connections that wait to be accepted: 5 unless said. A browser can open more
    # at once: Linux then makes one wait a second, and Windows refuses it.
    request_queue_size = 128

    # The local address is enough; reverse DNS can stall macOS runners.
    def server_bind(self):
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


API = "https://api.siliconflow.com/v1/chat/completions"
MODEL_DEFAULT = "deepseek-ai/DeepSeek-V4.1-Flash"
PRICE_IN, PRICE_IN_CACHED, PRICE_OUT = 0.15, 0.003, 0.60  # USD / 1M
MAX_TOKENS = 1024
MIN_RESERVE_USD = 0.005
MAX_TURNS = 40
CMD_TIMEOUT = 120
SESSION_TIMEOUT = 1200
OUTPUT_TAIL = 12000
REPEAT_LIMIT = 3
TRANSCRIPT_ARG_MAX = 300
TRANSCRIPT_RESULT_MAX = 500
PORT = 8901
BASE = f"http://127.0.0.1:{PORT}"

ALL_ARMS = ["nav-default", "nav-batch", "nav-help", "agent-browser",
            "playwright-cli", "playwright-mcp", "chrome-devtools-mcp",
            "nav-user"]
ALL_TASKS = ["search", "form", "table", "catalog"]
ARM_TASKS = {"nav-user": ["form"]}  # an arm that runs only these tasks
USER_PORT = 9222  # the user browser's remote debugging port (nav-user)
CLI_TOOL = {"nav-default": "navigera", "nav-batch": "navigera",
            "nav-help": "navigera", "nav-user": "navigera",
            "agent-browser": "agent-browser",
            "playwright-cli": "playwright-cli"}


# ---------------------------------------------------------------- site

class Site:
    """Per-session page data and the record of what was done."""

    def __init__(self):
        self.lock = threading.Lock()
        self.reset(0)

    def reset(self, seed):
        rng = random.Random(seed)
        with self.lock:
            self.rows = rng.randint(14, 29)
            self.prices = [rng.randint(3, 97) * 10 for _ in range(self.rows)]
            self.items = rng.randint(23, 38)
            self.names = [f"{rng.choice(ADJ)} {rng.choice(NOUN)} {i + 1}"
                          for i in range(self.items)]
            self.events = []
            self.loads = 0

    def load(self):
        """A new form page load's number (the order it places carries it)."""
        with self.lock:
            self.loads += 1
            return self.loads

    def record(self, kind, **data):
        with self.lock:
            self.events.append({"kind": kind, **data})

    def saw(self, kind, pred):
        with self.lock:
            return any(e["kind"] == kind and pred(e) for e in self.events)


ADJ = ["Red", "Blue", "Quiet", "Swift", "Bright", "Small", "Large", "Smart"]
NOUN = ["Lamp", "Kettle", "Chair", "Desk", "Fan", "Clock", "Mug", "Shelf"]
PAGE = 10

HOME = """<!doctype html><html><head><title>Bench Home</title></head><body>
<h1>Bench Home</h1><p>Welcome to the local shop.</p>
<nav><a href="/form.html">Order form</a> | <a href="/table.html">Price table</a>
 | <a href="/catalog.html">Catalog</a></nav>
<label>Search products <input id="search"></label>
<button id="go">Search</button><p id="out" role="status"></p>
<script>
document.getElementById('go').onclick = async () => {
  const q = document.getElementById('search').value;
  document.getElementById('out').textContent = 'Searching...';
  const r = await fetch('/api/search?q=' + encodeURIComponent(q));
  const j = await r.json();
  document.getElementById('out').textContent = 'Results for: ' + j.q + ' (' + j.n + ' products)';
};
</script></body></html>"""

FORM = """<!doctype html><html><head><title>Bench Form</title></head><body>
<h1>Order form</h1>
<form id="order"><label>Name <input id="name" name="name"></label><br>
<label>City <select id="city" name="city"><option>Paris</option><option>Berlin</option>
<option>Tokyo</option><option>Lima</option></select></label><br>
<label><input type="checkbox" id="agree" name="agree"> I agree to the terms</label><br>
<button type="submit">Submit order</button></form><p id="done" role="status"></p>
<script>
const LOAD = __LOAD__;
document.getElementById('order').onsubmit = async e => {
  e.preventDefault();
  const body = JSON.stringify({load: LOAD, name: document.getElementById('name').value,
    city: document.getElementById('city').value,
    agree: document.getElementById('agree').checked});
  const r = await fetch('/api/order', {method: 'POST', body});
  const j = await r.json();
  document.getElementById('done').textContent = j.ok
    ? 'Order placed for ' + j.name + ' in ' + j.city
    : 'Error: ' + j.error;
};
</script></body></html>"""

CATALOG = """<!doctype html><html><head><title>Catalog</title></head><body>
<h1>Catalog</h1><ul id="items"></ul>
<button id="more">Load more</button>
<script>
let page = 0;
async function load() {
  const b = document.getElementById('more');
  b.disabled = true; b.textContent = 'Loading...';
  const r = await fetch('/api/items?page=' + page);
  const j = await r.json();
  for (const n of j.items) {
    const li = document.createElement('li'); li.textContent = n;
    document.getElementById('items').appendChild(li);
  }
  page += 1;
  if (j.more) { b.disabled = false; b.textContent = 'Load more'; }
  else { b.remove(); }
}
document.getElementById('more').onclick = load;
load();
</script></body></html>"""


def table_page(site):
    rows = "".join(f"<tr><td>Item {i + 1}</td><td>{p}</td></tr>"
                   for i, p in enumerate(site.prices))
    return ("<!doctype html><html><head><title>Bench Table</title></head>"
            "<body><h1>Price table</h1><table id=prices><thead><tr>"
            "<th>Item</th><th>Price</th></tr></thead><tbody>"
            f"{rows}</tbody></table></body></html>")


def make_handler(site):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *a):
            pass

        def send(self, code, body, ctype="text/html; charset=utf-8"):
            data = body.encode()
            self.send_response(code)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            try:
                self.wfile.write(data)
            except OSError:
                pass  # the page navigated away mid-request

        def do_GET(self):
            u = urlparse(self.path)
            q = parse_qs(u.query)
            if u.path in ("/", "/index.html"):
                return self.send(200, HOME)
            if u.path == "/form.html":
                return self.send(200, FORM.replace("__LOAD__", str(site.load())))
            if u.path == "/table.html":
                return self.send(200, table_page(site))
            if u.path == "/catalog.html":
                return self.send(200, CATALOG)
            if u.path == "/api/search":
                term = q.get("q", [""])[0].strip()
                time.sleep(0.3)
                site.record("search", q=term)
                return self.send(200, json.dumps({"q": term, "n": 3}),
                                 "application/json")
            if u.path == "/api/items":
                page = int(q.get("page", ["0"])[0] or 0)
                time.sleep(0.4)
                chunk = site.names[page * PAGE:(page + 1) * PAGE]
                site.record("items", page=page)
                more = (page + 1) * PAGE < len(site.names)
                return self.send(200, json.dumps({"items": chunk,
                                                  "more": more}),
                                 "application/json")
            return self.send(404, "<h1>Not found</h1>")

        def do_POST(self):
            u = urlparse(self.path)
            n = int(self.headers.get("Content-Length") or 0)
            raw = self.rfile.read(n).decode(errors="replace")
            if u.path == "/api/order":
                try:
                    d = json.loads(raw)
                except Exception:
                    d = {}
                name = str(d.get("name", "")).strip()
                city = str(d.get("city", "")).strip()
                agree = bool(d.get("agree"))
                if not agree:
                    return self.send(200, json.dumps(
                        {"ok": False, "error": "accept the terms"}),
                        "application/json")
                site.record("order", name=name, city=city, load=d.get("load"))
                return self.send(200, json.dumps(
                    {"ok": True, "name": name, "city": city}),
                    "application/json")
            return self.send(404, "{}", "application/json")
    return Handler


def task_def(task, site):
    """(goal, judge): judge(final_answer) -> bool, from the site's state."""
    if task == "search":
        return ("On the home page, search for 'headphones' and report the "
                "results line exactly as the page shows it.",
                lambda a: site.saw("search",
                                   lambda e: e["q"].lower() == "headphones")
                and "results for: headphones" in a.lower())
    if task == "form":
        return ("On the order form, place an order for name Alex, city "
                "Tokyo, with the terms accepted, and report the "
                "confirmation line.",
                lambda a: site.saw("order", lambda e: e["name"] == "Alex"
                                   and e["city"] == "Tokyo")
                and "order placed for alex in tokyo" in a.lower())
    if task == "table":
        want = f"{site.rows} rows, last={site.prices[-1]}"
        return ("On the price table, report how many rows the table body "
                "has and the last row's price, in the form "
                "'N rows, last=P'.",
                lambda a: want in a.replace("  ", " "))
    if task == "catalog":
        n, last = len(site.names), site.names[-1]
        return ("On the catalog page, load every item (the list loads in "
                "pages), then report how many items there are in total "
                "and the name of the last item, in the form "
                "'N items, last=NAME'.",
                lambda a: f"{n} items" in a and last.lower() in a.lower())
    raise ValueError(task)


def user_task(task, site, user):
    """nav-user's goal, said the way a user says it; the order must come
    from the user's own form tab (its load number), not a tab of the
    agent's."""
    if task == "form":
        return ("The user says: \"Fill in the order form in my current "
                "tab: name Alex, city Tokyo, terms accepted. Submit it and "
                "tell me the confirmation line.\"",
                lambda a: site.saw("order", lambda e: e["name"] == "Alex"
                                   and e["city"] == "Tokyo"
                                   and e.get("load") == user.form_load)
                and "order placed for alex in tokyo" in a.lower())
    raise ValueError(f"nav-user runs only {ARM_TASKS['nav-user']}")


def check_site():
    """Every page answers 200 with its marker, and the order API
    records: a broken site stops the run before any model call."""
    marks = {"/": "Bench Home", "/form.html": "Order form",
             "/table.html": "Price table", "/catalog.html": "Catalog"}
    for path, mark in marks.items():
        with urllib.request.urlopen(BASE + path, timeout=10) as r:
            body = r.read().decode()
            if r.status != 200 or mark not in body:
                raise SystemExit(f"site check failed: {path}")
    req = urllib.request.Request(BASE + "/api/order", method="POST",
                                 data=b'{"name":"x","city":"y","agree":true}')
    with urllib.request.urlopen(req, timeout=10) as r:
        if not json.loads(r.read()).get("ok"):
            raise SystemExit("site check failed: /api/order")


# ---------------------------------------------------------------- model

class BudgetStop(RuntimeError):
    pass


class Budget:
    def __init__(self, total):
        self.total, self.spent, self.reserved = total, 0.0, 0.0

    def reserve(self, amount):
        if self.spent + self.reserved + amount > self.total:
            raise BudgetStop(f"budget: spent {self.spent:.4f} + "
                             f"{amount:.4f} > {self.total}")
        self.reserved += amount

    def settle(self, amount, cost):
        self.reserved = max(0.0, self.reserved - amount)
        self.spent += cost


def reserve_for(body, messages):
    # Conditional ceiling, NOT a verified bound. For a byte-level BPE
    # tokenizer every token spans at least one input byte, so prompt tokens
    # would never exceed the UTF-8 byte count of the full serialized request
    # body (message texts, tool defs, model name, everything the provider
    # sees). Whether this provider's model tokenizes that way is UNVERIFIED,
    # and the chat-template slack (32 tokens per message, 512 per request,
    # far above any known template's role markers and tool-call framing) is
    # a heuristic. Use for admission control only; settle() consumes calculated
    # cost estimates on success and consumes the reservation on unknown outcomes, so
    # this reserve is accounting, not a proven cap. Output is hard-bounded
    # by max_tokens.
    n = len(body.encode()) + 32 * len(messages) + 512
    return max(MIN_RESERVE_USD, (n * PRICE_IN + MAX_TOKENS * PRICE_OUT) / 1e6)


TOOLS = [{"type": "function", "function": {
    "name": "run_shell_command",
    "description": "Run one command and return its output.",
    "parameters": {"type": "object",
                   "properties": {"command": {"type": "string"}},
                   "required": ["command"]}}}]


# Reporting schema v1: input includes cached input. Null is unknown, not zero.
# Prices are estimates from a dated public rate card, not provider charges.
RATE_CARD = {
    "model": MODEL_DEFAULT, "currency": "USD", "per_tokens": 1_000_000,
    "read_at": "2026-11-05", "source": "https://www.siliconflow.com/pricing",
    "input_uncached": "0.15", "input_cached": "0.003",
    "output_uncached": "0.60", "output_cached": None,
}
TOKEN_FIELDS = ("input_total", "input_cached", "input_uncached",
                "output_total", "output_cached", "output_uncached")


def token_value(obj, key):
    value = obj.get(key) if isinstance(obj, dict) else None
    return value if type(value) is int and value >= 0 else None


def usage_record(raw, model):
    u = raw if isinstance(raw, dict) else {}
    p, c = token_value(u, "prompt_tokens"), token_value(u, "completion_tokens")
    cached = token_value(u.get("prompt_tokens_details"), "cached_tokens")
    # This provider does not document output caching. Do not invent a zero.
    od = u.get("completion_tokens_details")
    output_cached = token_value(od, "cached_tokens")
    output_reported = isinstance(od, dict) and "cached_tokens" in od
    valid_in = p is not None and cached is not None and cached <= p
    valid_out = c is not None and (not output_reported or
                 (output_cached is not None and output_cached <= c))
    tokens = {"input_total": p, "input_cached": cached,
              "input_uncached": p - cached if valid_in else None,
              "output_total": c, "output_cached": output_cached,
              "output_uncached": (c - output_cached if output_reported and valid_out
                                  else c if valid_out else None)}
    status = {k: "reported" if tokens[k] is not None else "missing"
              for k in TOKEN_FIELDS}
    for k in ("input_uncached", "output_uncached"):
        if tokens[k] is not None:
            status[k] = "derived"
    if not output_reported:
        status["output_cached"] = "unsupported"
    issues = []
    if p is not None and cached is not None and cached > p:
        issues.append("cached input exceeds total input")
    if output_reported and not valid_out:
        issues.append("invalid cached output usage")
    rates = dict(RATE_CARD) if model == MODEL_DEFAULT else {
        "model": model, "currency": "USD", "per_tokens": 1_000_000,
        "read_at": None, "source": None, **{k: None for k in
        ("input_uncached", "input_cached", "output_uncached", "output_cached")}}
    parts = {}
    for k in ("input_uncached", "input_cached", "output_uncached", "output_cached"):
        n, rate = tokens[k], rates[k]
        parts[k] = (float(Decimal(n) * Decimal(rate) / Decimal(1_000_000))
                    if n is not None and rate is not None else None)
    required = [parts[k] for k in ("input_uncached", "input_cached", "output_uncached")]
    # Unsupported cached output adds no separate component; a reported positive
    # cache count requires a verified rate before a total can be estimated.
    cache_cost_known = not output_reported or output_cached == 0 or parts["output_cached"] is not None
    total = (float(sum(Decimal(str(v)) for v in required) +
             Decimal(str(parts["output_cached"] or 0)))
             if all(v is not None for v in required) and cache_cost_known and not issues else None)
    return {"raw_usage": raw, "tokens": tokens, "token_status": status,
            "rates": rates, "estimated_cost_components_usd": parts,
            "estimated_cost_usd": total, "provider_charge_usd": None,
            "provider_charge_status": "not_reported", "issues": issues}


def append_call(journal, event):
    if journal is None:
        return
    journal["calls"].append(event)
    with open(journal["path"], "a", encoding="utf-8") as f:
        f.write(json.dumps(event, ensure_ascii=False) + "\n")


def chat(key, model, messages, budget, journal=None):
    body = json.dumps({"model": model, "messages": messages,
                       "temperature": 0, "max_tokens": MAX_TOKENS,
                       "tools": TOOLS})
    amount = reserve_for(body, messages)
    budget.reserve(amount)
    req = urllib.request.Request(API, data=body.encode(), headers={
        "Authorization": f"Bearer {key}", "Content-Type": "application/json"})
    start, status = time.monotonic(), None
    event = {"schema_version": 1, "timestamp": dt.datetime.now(dt.timezone.utc).isoformat(),
             "model": model, "http_status": None,
             "retry_count": 0, "attempt": 1, "reservation_usd": amount,
             "request_bytes": len(body.encode()), "message_count": len(messages),
             "context_strategy": "append-only history; stable initial instructions",
             "provider_charge_usd": None, "provider_charge_status": "not_reported"}
    if journal is not None:
        event.update(journal["identity"])
        event["call_index"] = len(journal["calls"]) + 1
    try:
        with urllib.request.urlopen(req, timeout=120) as r:
            status = r.status
            resp = json.loads(r.read())
        event.update(usage_record(resp.get("usage"), model))
        event["response_model"] = resp.get("model")
        event["provider_request_id"] = resp.get("id")
        # Persist usage even if the successful HTTP response has no answer.
        message = resp["choices"][0]["message"]
    except Exception as e:
        event.setdefault("raw_usage", None)
        event["estimated_cost_usd"] = None
        event.update({"status": "cost_unknown", "error_type": type(e).__name__,
                      "http_status": getattr(e, "code", status),
                      "wall_ms": round((time.monotonic() - start) * 1000),
                      "unknown_exposure_bound_usd": amount,
                      "bound_verified": False})
        append_call(journal, event)
        # Conservatively consume the reservation for admission control. This
        # is exposure, NOT measured spend; the input bound is not verified.
        budget.settle(amount, amount)
        raise RuntimeError(f"model request failed: {type(e).__name__}") from e
    cost = event["estimated_cost_usd"]
    event.update({"status": "ok" if cost is not None else "usage_unknown",
                  "http_status": status,
                  "wall_ms": round((time.monotonic() - start) * 1000),
                  "unknown_exposure_bound_usd": amount if cost is None else 0,
                  "bound_verified": False})
    append_call(journal, event)
    budget.settle(amount, cost if cost is not None else amount)
    return message, event


def decimal_sum(values):
    return float(sum((Decimal(str(v)) for v in values), Decimal(0)))


def complete_sum(values):
    if not values or any(v is None for v in values):
        return None
    return sum(values) if all(type(v) is int for v in values) else decimal_sum(values)


def session_usage(calls):
    tokens = {k: complete_sum([c.get("tokens", {}).get(k) for c in calls])
              for k in TOKEN_FIELDS}
    costs = [c.get("estimated_cost_usd") for c in calls]
    return {"tokens": tokens, "estimated_cost_usd": complete_sum(costs),
            "known_estimated_cost_subtotal_usd": decimal_sum(v for v in costs if v is not None),
            "unknown_cost_calls": sum(c.get("estimated_cost_usd") is None for c in calls),
            "unknown_exposure_bound_usd": decimal_sum(c.get("unknown_exposure_bound_usd", 0) for c in calls),
            "provider_charge_usd": None, "provider_charge_status": "not_reported",
            "token_status": {k: ("unsupported" if k == "output_cached" and calls and
              all(c.get("token_status", {}).get(k) == "unsupported" for c in calls)
              else "known" if tokens[k] is not None else "missing") for k in TOKEN_FIELDS},
            "attempted_calls": len(calls),
            "completed_calls": sum(c["status"] != "cost_unknown" for c in calls)}


def shown(value):
    return "unknown" if value is None else str(value)


def result_line(rec):
    u, t = rec["usage"], rec["usage"]["tokens"]
    cached_out = ("unsupported" if u["token_status"]["output_cached"] == "unsupported"
                  else shown(t["output_cached"]))
    total = (t["input_total"] + t["output_total"] if
             t["input_total"] is not None and t["output_total"] is not None else None)
    return (f"RESULT arm={rec['arm']} task={rec['task']} rep={rec['rep']} "
            f"success={int(rec['success'])} turns={rec['turns']} tokens={shown(total)} "
            f"input={shown(t['input_total'])} cached_input={shown(t['input_cached'])} "
            f"uncached_input={shown(t['input_uncached'])} output={shown(t['output_total'])} "
            f"cached_output={cached_out} estimated_cost_usd={shown(u['estimated_cost_usd'])} "
            f"provider_charge_usd=unknown attempted_calls={u['attempted_calls']} "
            f"cost_unknown_calls={u['unknown_cost_calls']} wall_ms={rec['wall_ms']} "
            f"stop={rec['stop'].split(' ')[0]}")


# ---------------------------------------------------------------- tools

def chrome_path():
    env = os.environ.get("CHROME_PATH")
    if env:
        return env
    hits = sorted(glob.glob(os.path.expanduser(
        "~/.cache/ms-playwright/chromium-*/chrome-linux64/chrome")))
    return hits[-1] if hits else "chrome"


def tool_env():
    """What a tool's process sees: no API key, no runner tokens."""
    keep = ("PATH", "HOME", "LANG", "TMPDIR", "CHROME_BIN",
            "PLAYWRIGHT_BROWSERS_PATH", "XDG_RUNTIME_DIR")
    env = {k: v for k, v in os.environ.items() if k in keep}
    env["CHROME_PATH"] = chrome_path()
    return env


def user_chrome_bin():
    for env in ("CHROME_PATH", "CHROME_BIN"):
        if os.environ.get(env):
            return os.environ[env]
    for name in ("google-chrome", "google-chrome-stable", "chromium",
                 "chromium-browser", "chrome"):
        hit = shutil.which(name)
        if hit:
            return hit
    return chrome_path()


class UserBrowser:
    """The nav-user arm's "user": a Chrome with remote debugging on and
    three tabs, the order form last and current. The form tab's load
    number tells the judge whether the order came from that tab."""

    def __init__(self, site, cwd):
        self.site = site
        self.url = f"http://127.0.0.1:{USER_PORT}"
        self.p = subprocess.Popen(
            [user_chrome_bin(), "--headless=new",
             f"--remote-debugging-port={USER_PORT}",
             f"--user-data-dir={os.path.join(cwd, 'user-profile')}",
             "--no-first-run", "--no-default-browser-check", "--no-sandbox",
             BASE + "/"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        deadline = time.monotonic() + 20
        while True:
            try:
                self.json("version")
                break
            except OSError:
                if time.monotonic() > deadline or self.p.poll() is not None:
                    self.stop()
                    raise RuntimeError("the user browser did not start")
                time.sleep(0.2)
        self.json("new?" + BASE + "/table.html", "PUT")
        before = site.loads
        form = self.json("new?" + BASE + "/form.html", "PUT")
        while site.loads == before and time.monotonic() < deadline:
            time.sleep(0.05)
        self.form_load = site.loads
        self.json("activate/" + form["id"])
        self.tabs = {t["id"] for t in self.pages()}

    def json(self, path, method="GET"):
        req = urllib.request.Request(f"{self.url}/json/{path}", method=method)
        with urllib.request.urlopen(req, timeout=5) as r:
            body = r.read().decode()
        try:
            return json.loads(body)
        except ValueError:
            return body

    def pages(self):
        return [t for t in self.json("list") if t.get("type") == "page"]

    def after(self):
        """What the session left: the user's tabs still open, others left."""
        try:
            ids = {t["id"] for t in self.pages()}
        except (OSError, ValueError):
            return {"user_tabs_kept": None, "tabs_left": None}
        return {"user_tabs_kept": f"{len(ids & self.tabs)}/{len(self.tabs)}",
                "tabs_left": len(ids - self.tabs)}

    def stop(self):
        self.p.kill()
        self.p.wait()


class ToolHang(RuntimeError):
    """The tool stopped answering: the session ends, classed as such."""


class McpServer:
    """A persistent MCP server over stdio JSON-RPC. Replies are read on a
    thread of their own, so a server that stops answering costs one call's
    deadline, not the whole job."""

    def __init__(self, cmd, env_extra):
        env = tool_env()
        env.update(env_extra)
        self.p = subprocess.Popen(cmd, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, text=True,
                                  bufsize=1, env=env)
        self.lines = queue.Queue()
        threading.Thread(target=self._pump, daemon=True).start()
        self.rid = 0
        try:
            self.rpc("initialize", {"protocolVersion": "2024-11-05",
                                    "capabilities": {},
                                    "clientInfo": {"name": "llm-bench",
                                                   "version": "2"}})
            self._send({"jsonrpc": "2.0",
                        "method": "notifications/initialized"})
            tools = self.rpc("tools/list", {})
        except Exception:
            self.p.kill()
            raise
        self.tool_names = [t.get("name") for t in
                           tools.get("result", {}).get("tools", [])]

    def _pump(self):
        for line in self.p.stdout:
            self.lines.put(line)
        self.lines.put(None)

    def _send(self, obj):
        self.p.stdin.write(json.dumps(obj) + "\n")
        self.p.stdin.flush()

    def rpc(self, method, params, timeout=CMD_TIMEOUT):
        self.rid += 1
        rid = self.rid
        self._send({"jsonrpc": "2.0", "id": rid, "method": method,
                    "params": params})
        deadline = time.monotonic() + timeout
        while True:
            left = deadline - time.monotonic()
            if left <= 0:
                raise ToolHang(f"{method}: no answer within {timeout} s")
            try:
                line = self.lines.get(timeout=left)
            except queue.Empty:
                continue
            if line is None:
                return {}
            try:
                d = json.loads(line)
            except ValueError:
                continue
            if d.get("id") == rid:
                return d

    def call(self, name, args):
        return self.rpc("tools/call", {"name": name, "arguments": args})

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(timeout=10)
        except Exception:
            self.p.kill()
            self.p.wait()


def bins(tools_dir, nav_bin):
    nm = os.path.join(tools_dir, "node_modules", ".bin")
    return {"navigera": nav_bin,
            "agent-browser": os.path.join(nm, "agent-browser"),
            "playwright-cli": os.path.join(nm, "playwright-cli")}


def vocab(arm, sess):
    """The arm's prompt block: the same shape and length for every tool."""
    if arm == "nav-help":
        p = f"navigera -s {sess}"
        return (f"Browser tool: the navigera CLI, already running on the "
                f"home page. Run its commands as `{p} <command>`; "
                f"`navigera --help` lists them.")
    if arm == "nav-user":
        p = f"navigera -s {sess}"
        return (f"Browser tool: the navigera CLI. The user's own Chrome is "
                f"open with their tabs; navigera is not connected to it yet: "
                f"`{p} start --auto-connect` connects, `{p} tab-list` lists "
                f"the tabs. Commands: `{p} ax` (the page as a tree with "
                f"[ref=N]), `{p} click <ref>`, `{p} fill <ref> <text>`, "
                f"`{p} select <ref> <value>`, `{p} check <ref>`, `{p} press "
                f"<key>`, `{p} text --selector <css>`, `{p} eval <js>`; "
                f"`navigera --help` lists more.")
    if arm.startswith("nav-"):
        p = f"navigera -s {sess}"
        extra = ""
        if arm == "nav-batch":
            extra = (f" Several steps may go in ONE call: `{p} batch "
                     f"<<'EOF'` with one navigera command per line, then "
                     f"EOF; it stops at the first failing line.")
        return (f"Browser tool: the navigera CLI. Commands: `{p} goto "
                f"<url>`, `{p} ax` (the page as a tree with [ref=N]), "
                f"`{p} click <ref>`, `{p} fill <ref> <text>`, `{p} select "
                f"<ref> <value>`, `{p} check <ref>`, `{p} press <key>`, "
                f"`{p} text --selector <css>`, `{p} eval <js>`; "
                f"`navigera --help` lists more.{extra}")
    if arm == "agent-browser":
        p = "agent-browser"
        return (f"Browser tool: the agent-browser CLI. Commands: `{p} open "
                f"<url>`, `{p} snapshot` (the page as a tree with refs), "
                f"`{p} click @<ref>`, `{p} fill @<ref> <text>`, `{p} select "
                f"@<ref> <value>`, `{p} check @<ref>`, `{p} press <key>`, "
                f"`{p} get text <selector>`, `{p} eval <js>`; "
                f"`agent-browser --help` lists more.")
    if arm == "playwright-cli":
        p = f"playwright-cli -s {sess}"
        return (f"Browser tool: the playwright-cli CLI. Commands: `{p} goto "
                f"<url>`, `{p} snapshot` (the page as a tree with refs), "
                f"`{p} click <ref>`, `{p} fill <ref> <text>`, `{p} select "
                f"<ref> <value>`, `{p} check <ref>`, `{p} press <key>`, "
                f"`{p} eval <js>`; `playwright-cli --help` lists more.")
    if arm == "playwright-mcp":
        return ("Browser tool: the Playwright MCP server (running). Send "
                "`mcp <tool> <json-args>` lines, e.g. `mcp browser_snapshot "
                "{}`, `mcp browser_click {\"element\": \"...\", \"ref\": "
                "\"...\"}`. Only `mcp` lines are accepted.")
    if arm == "chrome-devtools-mcp":
        return ("Browser tool: the Chrome DevTools MCP server (running). "
                "Send `mcp <tool> <json-args>` lines, e.g. `mcp "
                "take_snapshot {}`, `mcp click {\"uid\": \"...\"}`. Only "
                "`mcp` lines are accepted.")
    raise ValueError(arm)


def split_heredoc(command):
    """`cmd <<'EOF'\\nbody\\nEOF` -> (cmd, body); else (command, None)."""
    first, nl, rest = command.partition("\n")
    if "<<" not in first:
        return command, None
    head, _, marker = first.partition("<<")
    marker = marker.strip().strip("'\"")
    if not marker or not nl:
        return command, None
    lines = rest.split("\n")
    body = []
    for line in lines:
        if line.strip() == marker:
            break
        body.append(line)
    return head.strip(), "\n".join(body) + "\n"


def gate_cli(arm, command, sess, b):
    """argv for an allowed command, or an error string."""
    tool = CLI_TOOL[arm]
    cmd, stdin = split_heredoc(command.strip())
    if stdin is not None and arm != "nav-batch":
        return None, None, "error: heredocs are only for navigera batch"
    lex = shlex.shlex(cmd, posix=True, punctuation_chars=True)
    lex.whitespace_split = True
    try:
        argv = list(lex)
    except ValueError as e:
        return None, None, f"error: cannot parse the command: {e}"
    if not argv:
        return None, None, "error: empty command"
    if any(t and all(ch in "();<>|&" for ch in t) for t in argv):
        return None, None, (f"error: one `{tool}` command per call: no "
                            f"pipes, redirects, `&&` or `;`")
    if os.path.basename(argv[0]) != tool:
        return None, None, (f"error: this arm runs only `{tool}` "
                            f"commands")
    argv[0] = b[tool]
    return argv, stdin, None


def run_cli(argv, stdin, cwd):
    try:
        r = subprocess.run(argv, input=stdin, capture_output=True,
                           stdin=None if stdin is not None
                           else subprocess.DEVNULL,
                           text=True, timeout=CMD_TIMEOUT, cwd=cwd,
                           env=tool_env())
        return (r.stdout + r.stderr)[-OUTPUT_TAIL:] or "(no output)"
    except subprocess.TimeoutExpired:
        return "error: command timed out"
    except OSError as e:
        return f"error: {e}"


def setup_arm(arm, sess, b, cwd):
    """Start the tool with its browser open on the home page."""
    home = BASE + "/"
    if arm == "nav-user":
        return None  # the agent connects to the user's browser itself
    if arm.startswith("nav-"):
        run_cli([b["navigera"], "-s", sess, "start", "--headless"], None, cwd)
        run_cli([b["navigera"], "-s", sess, "goto", home], None, cwd)
        return None
    if arm == "agent-browser":
        run_cli([b["agent-browser"], "open", home], None, cwd)
        return None
    if arm == "playwright-cli":
        run_cli([b["playwright-cli"], "-s", sess, "open", home], None, cwd)
        return None
    tools_dir = os.environ.get("TOOLS_DIR", "tools-npm")
    if arm == "playwright-mcp":
        cfg = {"browser": {"browserName": "chromium", "launchOptions": {
            "executablePath": chrome_path(), "chromiumSandbox": False,
            "args": ["--no-sandbox"]}}}
        cfg_path = os.path.join(cwd, "mcp-pw.config.json")
        with open(cfg_path, "w") as f:
            json.dump(cfg, f)
        mcp = McpServer(["node", npm_bin(tools_dir, "@playwright/mcp", "playwright-mcp"),
                         "--headless", "--config", cfg_path], {})
        try:
            mcp.call("browser_navigate", {"url": home})
        except Exception:
            mcp.close()
            raise
        return mcp
    if arm == "chrome-devtools-mcp":
        mcp = McpServer(["node", npm_bin(tools_dir, "chrome-devtools-mcp", "chrome-devtools-mcp"),
            "--headless",
            "--no-usage-statistics", "--isolated",
            "--executablePath", chrome_path(),
            "--chrome-arg=--no-sandbox",
            "--chrome-arg=--disable-setuid-sandbox"], {})
        try:
            mcp.call("list_pages", {})
            mcp.call("navigate_page", {"url": home})
        except Exception:
            mcp.close()
            raise
        return mcp
    raise ValueError(arm)


def npm_bin(tools_dir, package, name):
    """The script a package's `bin` entry names, read from its package.json:
    a release may move it (chrome-devtools-mcp 1.13.0 moved its from
    build/src/bin to out/Default/gen/src/bin, and the arm ran 0 turns)."""
    root = os.path.join(tools_dir, "node_modules", *package.split("/"))
    with open(os.path.join(root, "package.json")) as f:
        bins = json.load(f).get("bin")
    rel = bins if isinstance(bins, str) else bins[name]
    return os.path.join(root, rel)


def cleanup(arm, sess, b, cwd, mcp):
    if mcp is not None:
        mcp.close()
        return
    if arm.startswith("nav-"):
        run_cli([b["navigera"], "-s", sess, "quit"], None, cwd)
    elif arm == "agent-browser":
        run_cli([b["agent-browser"], "close"], None, cwd)
    elif arm == "playwright-cli":
        run_cli([b["playwright-cli"], "-s", sess, "close"], None, cwd)


def exec_command(command, arm, sess, b, cwd, mcp):
    if mcp is not None:
        s = command.strip()
        if not s.startswith("mcp "):
            return "error: this arm accepts only `mcp <tool> <json-args>` lines"
        name, _, argstr = s[4:].strip().partition(" ")
        try:
            args = json.loads(argstr) if argstr.strip() else {}
        except Exception as e:
            return f"error: bad json args: {e}"
        try:
            d = mcp.call(name, args)
        except ToolHang:
            raise
        except Exception as e:
            return f"error: mcp call failed: {e}"
        res = d.get("result") or d.get("error") or {}
        parts = [c.get("text", "") for c in res.get("content", [])
                 if c.get("type") == "text"]
        text = "\n".join(parts) if parts else json.dumps(res)
        if res.get("isError"):
            text = "error: " + text
        return text[-OUTPUT_TAIL:]
    argv, stdin, err = gate_cli(arm, command, sess, b)
    if err:
        return err
    return run_cli(argv, stdin, cwd)


def command_op(command, mcp):
    """The browser operation a command performs: the MCP tool name for the
    MCP arm (`mcp <tool> <json>`), else the navigera subcommand after the
    session flags. `batch` stays one entry: its steps share the shell
    call's gap, so it never counts as a goto for the gate metric."""
    s = command.strip()
    if mcp is not None:
        return s[4:].strip().partition(" ")[0] if s.startswith("mcp ") else ""
    t = s.split()
    i = 1
    while i < len(t) and t[i].startswith("-"):
        i += 2 if t[i] in ("-s", "--session", "--output") else 1
    return t[i] if i < len(t) else ""


# ---------------------------------------------------------------- loop

def run_session(key, model, arm, task, rep, b, site, budget, out_dir):
    sess = f"{arm}-{task}-{rep}"
    seed = zlib.crc32(f"{task}-{rep}".encode())  # same page data for every arm
    site.reset(seed)
    goal, judge = task_def(task, site)
    cwd = tempfile.mkdtemp(prefix="llmb-")
    mcp = None
    user = None
    tabs = {}
    t0 = time.monotonic()
    turns = 0
    journal = {"calls": [], "path": os.path.join(out_dir, f"{sess}.usage.jsonl"),
               "identity": {"arm": arm, "task": task, "rep": rep}}
    with open(journal["path"], "w", encoding="utf-8"):
        pass
    success = False
    answer = ""
    stop = "max-turns"
    transcript = []
    pauses = []
    prev_end = None
    try:
        if arm == "nav-user":
            user = UserBrowser(site, cwd)
            goal, judge = user_task(task, site, user)
        mcp = setup_arm(arm, sess, b, cwd)
        block = vocab(arm, sess)
        if mcp is not None:
            block += " Tools: " + ", ".join(mcp.tool_names) + "."
        where = ("The browser is already open on the home page."
                 if user is None else
                 "The user has these pages open in their own Chrome.")
        prompt = (f"Task: {goal} Site: {BASE}/ (home), {BASE}/form.html, "
                  f"{BASE}/table.html, {BASE}/catalog.html. {where} "
                  f"{block} Use only "
                  f"run_shell_command, one browser command per call. When "
                  f"you have the answer, reply `DONE: <answer>` and stop.")
        messages = [{"role": "user", "content": prompt}]
        last = []
        while turns < MAX_TURNS:
            if time.monotonic() - t0 > SESSION_TIMEOUT:
                stop = "timeout"
                break
            msg, u = chat(key, model, messages, budget, journal)
            turns += 1
            messages.append(msg)
            calls = msg.get("tool_calls") or []
            if not calls:
                text = (msg.get("content") or "").strip()
                if "DONE" in text:
                    answer = text[text.index("DONE"):]
                    success = bool(judge(answer))
                    stop = "answered"
                    transcript.append(f"T{turns:02d} answer -> {answer[:300]}")
                    break
                messages.append({"role": "user", "content":
                                 "Continue with run_shell_command, or "
                                 "reply `DONE: <answer>`."})
                continue
            for i, call in enumerate(calls):
                try:
                    args = json.loads(call["function"].get("arguments") or "{}")
                except Exception:
                    args = {}
                command = str(args.get("command", ""))
                t_start = time.monotonic()
                out = exec_command(command, arm, sess, b, cwd, mcp)
                t_end = time.monotonic()
                pauses.append({
                    "op": command_op(command, mcp),
                    "cmd": " ".join(command.split())[:TRANSCRIPT_ARG_MAX],
                    "pause_ms": (round((t_start - prev_end) * 1000)
                                 if prev_end is not None else None),
                    "wall_ms": round((t_end - t_start) * 1000),
                    "shared_turn": i > 0,
                })
                prev_end = t_end
                transcript.append(
                    f"T{turns:02d} "
                    + " ".join(command.split())[:TRANSCRIPT_ARG_MAX]
                    + " -> "
                    + " ".join(out.split())[:TRANSCRIPT_RESULT_MAX])
                messages.append({"role": "tool", "tool_call_id": call["id"],
                                 "content": out})
                last.append(command)
                if len(last) >= REPEAT_LIMIT and \
                        len(set(last[-REPEAT_LIMIT:])) == 1:
                    messages.append({"role": "user", "content":
                                     "That command ran three times the "
                                     "same way; try something else."})
    except BudgetStop as e:
        stop = f"budget ({e})"
    except ToolHang as e:
        stop = f"tool-hang ({e})"
    except Exception as e:
        stop = f"error ({e})"
    finally:
        try:
            cleanup(arm, sess, b, cwd, mcp)
            if user is not None:
                tabs = user.after()
        finally:
            if user is not None:
                user.stop()
            shutil.rmtree(cwd, ignore_errors=True)
    wall_ms = round((time.monotonic() - t0) * 1000)
    usage = session_usage(journal["calls"])
    rec = {"arm": arm, "task": task, "rep": rep, "success": success,
           "turns": turns, "prompt_tokens": usage["tokens"]["input_total"],
           "completion_tokens": usage["tokens"]["output_total"],
           "cached_tokens": usage["tokens"]["input_cached"],
           "usage": usage, "rate_card": RATE_CARD if model == MODEL_DEFAULT else None,
           "usage_jsonl": os.path.basename(journal["path"]),
           "wall_ms": wall_ms, "stop": stop, "pauses": pauses, **tabs}
    with open(os.path.join(out_dir, f"{sess}.json"), "w") as f:
        json.dump(rec, f, indent=2)
    line = result_line(rec)
    print(line, flush=True)
    print(f"::notice::{line}", flush=True)
    for t in transcript:
        print(f"  {t}", flush=True)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a") as f:
            f.write(f"\n#### {arm} / {task} / rep {rep}: success="
                    f"{int(success)}, turns={turns}, stop={stop}\n\n```\n")
            f.write("\n".join(transcript) + "\n```\n")
    return rec


def pct(xs, q):
    if not xs:
        return 0
    xs = sorted(xs)
    k = (len(xs) - 1) * q
    lo = int(k)
    return round(xs[lo] + (xs[hi := min(lo + 1, len(xs) - 1)] - xs[lo])
                 * (k - lo))


def pause_lines(records, arms):
    """Per-arm agent pace: how long the model pauses between browser
    commands, and how often the read-ahead gate would have fired."""
    out = []
    for arm in arms:
        rs = [r for r in records if r["arm"] == arm]
        gaps = [p["pause_ms"] for r in rs for p in r.get("pauses", [])
                if p["pause_ms"] is not None]
        if not gaps:
            continue
        shares = {t: sum(g >= t for g in gaps) / len(gaps)
                  for t in (500, 1000, 2000)}
        # The gate reads the three most recent gaps INCLUDING the current
        # command's (the driver pushes the elapsed time before checking),
        # so the window ends at the goto itself. Gaps are shell-call level,
        # not server-observed per browser step (a `batch`'s steps share one
        # gap); setup and the first command (no previous answer) are out.
        gates = {1000: [0, 0], 500: [0, 0]}
        for r in rs:
            ps = r.get("pauses", [])
            for i, p in enumerate(ps):
                if p["op"] not in ("goto", "browser_navigate"):
                    continue
                for t in gates:
                    gates[t][1] += 1
                    win = [q["pause_ms"] for q in ps[max(0, i - 2):i + 1]]
                    if len(win) == 3 and all(g is not None and g >= t
                                             for g in win):
                        gates[t][0] += 1
        out.append(
            f"PAUSES arm={arm} n={len(gaps)} "
            f"min={min(gaps)} p10={pct(gaps, 0.10)} p50={pct(gaps, 0.50)} "
            f"p90={pct(gaps, 0.90)} "
            f">=0.5s={shares[500]:.2f} >=1s={shares[1000]:.2f} "
            f">=2s={shares[2000]:.2f} "
            f"goto_gate@1s={gates[1000][0]}/{gates[1000][1]} "
            f"goto_gate@0.5s={gates[500][0]}/{gates[500][1]}")
    return out


def med(xs):
    return statistics.median(xs) if xs and all(x is not None for x in xs) else None


def table(records, arms, tasks):
    out = ["| arm | task | success | median calls | input incl cache | cached input | output | estimated USD median | estimated USD / success | median wall s |",
           "|---|---|---|---|---|---|---|---|---|---|"]
    for arm in arms:
        for task in tasks:
            rs = [r for r in records if r["arm"] == arm and r["task"] == task]
            if not rs:
                continue
            success = sum(r["success"] for r in rs)
            costs = [r["usage"]["estimated_cost_usd"] for r in rs]
            total = complete_sum(costs)
            # Include failed task spend in the numerator, never silently omit it.
            cps = total / success if total is not None and success else None
            vals = [arm, task, f"{success}/{len(rs)}",
                    shown(med([r["usage"]["attempted_calls"] for r in rs]))]
            vals += [shown(med([r["usage"]["tokens"][k] for r in rs]))
                     for k in ("input_total", "input_cached", "output_total")]
            vals += [shown(med(costs)), shown(cps),
                     shown(med([r["wall_ms"] / 1000 for r in rs]))]
            out.append("| " + " | ".join(vals) + " |")
    return "\n".join(out)


def run_usage(records, expected):
    costs = [r["usage"]["estimated_cost_usd"] for r in records]
    return {"expected_sessions": expected, "observed_sessions": len(records),
            "coverage_complete": len(records) == expected,
            "estimated_cost_usd": complete_sum(costs),
            "known_estimated_cost_subtotal_usd": decimal_sum(v for v in costs if v is not None),
            "unknown_cost_calls": sum(r["usage"]["unknown_cost_calls"] for r in records),
            "unknown_exposure_bound_usd": decimal_sum(r["usage"]["unknown_exposure_bound_usd"] for r in records),
            "provider_charge_usd": None, "provider_charge_status": "not_reported",
            "rates": RATE_CARD}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--arms", default=",".join(ALL_ARMS))
    ap.add_argument("--tasks", default=",".join(ALL_TASKS))
    ap.add_argument("--reps", type=int, default=3)
    ap.add_argument("--model", default=MODEL_DEFAULT)
    ap.add_argument("--out", default="results")
    ap.add_argument("--budget", type=float, default=1.00)
    ap.add_argument("--site-only", action="store_true",
                    help="serve the site and check it, then exit")
    args = ap.parse_args()
    site = Site()
    server = Server(("127.0.0.1", PORT), make_handler(site))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    check_site()
    print("site check: ok", flush=True)
    if args.site_only:
        return 0
    key = os.environ.get("SILICONFLOW_API_KEY")
    if not key:
        print("SILICONFLOW_API_KEY is not set", file=sys.stderr)
        return 2
    b = bins(os.environ.get("TOOLS_DIR", "tools-npm"),
             os.environ.get("NAV_BIN", "navigera"))
    os.makedirs(args.out, exist_ok=True)
    arms = [a for a in args.arms.split(",") if a]
    tasks = [t for t in args.tasks.split(",") if t]
    budget = Budget(args.budget)
    records = []
    plan = [(arm, task) for arm in arms for task in tasks
            if task in ARM_TASKS.get(arm, tasks)]
    for rep in range(1, args.reps + 1):
        for arm, task in plan:
            print(f"--- {arm} / {task} / rep {rep} ---", flush=True)
            records.append(run_session(key, args.model, arm, task, rep,
                                       b, site, budget, args.out))
    server.shutdown()
    with open(os.path.join(args.out, "summary.json"), "w") as f:
        json.dump({"model": args.model, "records": records,
                   "usage": run_usage(records, args.reps * len(plan)),
                   "admission_control_consumed_usd": budget.spent,
                   "admission_bound_verified": False}, f, indent=2)
    t = table(records, arms, tasks)
    print(t, flush=True)
    for line in pause_lines(records, arms):
        print(line, flush=True)
        print(f"::notice::{line}", flush=True)
    for row in t.split("\n")[2:]:
        print(f"::notice::{row}", flush=True)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a") as f:
            f.write(f"\n## Summary\n\nModel {args.model}, estimated cost "
                    f"{shown(run_usage(records, len(records))['estimated_cost_usd'])} USD; "
                    f"admission-control consumption is not billing.\n\n{t}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
