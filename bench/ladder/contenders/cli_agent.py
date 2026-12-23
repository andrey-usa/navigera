#!/usr/bin/env python3
"""Agent-style scenario: how an AI agent's tool calls drive a browser.

CLI tools run one process per step against a warm background session (the
way a shell tool works); MCP servers get one tools/call per step over a
persistent stdio connection (the way an MCP client works). Both run the
ladder's canonical session (listing page: title, count, 500-card extract;
fill + click filter; visible count; screenshot; detail page in a new tab:
title, rows) plus one accessibility snapshot, the agent's usual way to look
at a page.

Tools:
  nv      navigera --session <name> <op>          (Rust, this repo)
  ab      agent-browser --session <name> --json <op>  (Vercel Labs, Rust daemon)
  pw      playwright-cli -s=<name> <op>               (Microsoft, Playwright daemon)
  pwmcp   @playwright/mcp over stdio                   (Microsoft, MCP)
  cdmcp   chrome-devtools-mcp over stdio               (Google, Puppeteer, MCP)
  cdslim  chrome-devtools-mcp --slim                   (its three-tool mode)
  bu      browser-use, a Python cell per step on stdin (its own CLI)

`--slim` has navigate, evaluate and screenshot and nothing else: it fills and
clicks by script, reads the page's text where the others take a snapshot, and
opens the detail page in the same tab. browser-use attaches to a running
Chrome, so its `start` is this script launching one; it has no snapshot
command either, and prints the accessibility tree through its documented
`cdp()` route, as in ops_agent.py.

Extra steps, outside the canonical session and its total (`wall_s`):
`snapshot b`, a snapshot of the 1000-row detail page (the large page an
agent most often has to read), and for navigera `start warm` / `quit warm`,
a second session started while the first one's shared browser is still up.
`nvb` is navigera driven the way its skill tells agents to: the steps whose
outcome is known go in one `batch` call.

Snapshot sizes are of each tool's default output, what an agent reads
(navigera's compact tree, agent-browser without --json); the other steps
use the tools' JSON output to read values.

Prints one JSON line: {tool, wall_s, total_wall_s, calls, steps:[{op, ms}],
snapshot_bytes, snapshot_b_bytes, counts, extract_out}. `calls` is how many
tool calls (commands, or MCP tools/call) the canonical session took: an
agent's turns, which `batch` cuts. Env: NAVIGERA, CHROME_BIN, LADDER_BASE,
AGENT_BROWSER, PLAYWRIGHT_CLI, PLAYWRIGHT_MCP, CHROME_DEVTOOLS_MCP,
BROWSER_USE (binaries).
"""
import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import time

# navigera prints compact output by default; this reads its JSON lines.
os.environ.setdefault("NAVIGERA_OUTPUT", "json")

# Same expressions as nv_serve.py, written as IIFEs so a tool that evaluates
# the expression as-is (rather than calling a returned function) gets values.
# Steps outside the canonical session: reported, not part of wall_s.
EXTRA_OPS = ("snapshot b", "start warm", "quit warm")

TITLE = "(() => document.title)()"
CARDS = "(() => document.querySelectorAll('.card').length)()"
EXTRACT = ("(() => Array.from(document.querySelectorAll('.card')).map(c => ({"
           "t: c.querySelector('.t').textContent, "
           "p: c.querySelector('.p').textContent, "
           "v: c.dataset.vendor})))()")
VISIBLE = "(() => document.querySelectorAll('.card:not(.hidden)').length)()"
ROWS = "(() => document.querySelectorAll('#rows tr').length)()"

# What `--slim` does by script, having no tool for it.
PAGE_TEXT = "(() => document.body.innerText)()"
JS_FILL = ("(() => { const q = document.querySelector('#q'); q.value = 'widget'; "
           "q.dispatchEvent(new Event('input', {bubbles: true})); return q.value })()")
JS_CLICK = "(() => { document.querySelector('#search').click(); return true })()"

# browser-use: its skill's way to click (accessibility tree -> box -> point)
# and to read a page, the same cells ops_agent.py times.
BU_NAMES = '''
def _nm(n):
    v = n.get("name")
    return v.get("value") if isinstance(v, dict) else v
def _rl(n):
    v = n.get("role")
    return v.get("value") if isinstance(v, dict) else v
nodes = cdp("Accessibility.getFullAXTree")["nodes"]
'''
BU_SNAPSHOT = BU_NAMES + '''print("\\n".join(f"{_rl(n)} {_nm(n) or ''}" for n in nodes))
'''
BU_CLICK = BU_NAMES + '''hit = [n for n in nodes if _nm(n) == "Search" and _rl(n) == "button"][0]
q = cdp("DOM.getBoxModel", backendNodeId=hit["backendDOMNodeId"])["model"]["content"]
click_at_xy(sum(q[0::2]) / 4, sum(q[1::2]) / 4)
'''


# How long one CLI call may take before it is killed.
CALL_MAX_S = 120.0


def run(argv: list[str], env: dict, cwd: str | None = None, stdin: str | None = None) -> tuple[float, str]:
    """One CLI call: its time from spawn to exit, in ms, and its stdout.

    The limit is a timer of its own, never subprocess's `timeout=`: with
    one, Python does not block until the process exits but asks, and when
    the pipes closed a moment before the process could be reaped it sleeps
    1 ms (then 2, 4, ...) before asking again: a call of 2 to 5 ms would
    read 1 ms or more too long, whichever CLI tool it is.
    """
    late = threading.Event()
    p = None

    def stop():
        late.set()
        if p is not None:
            p.kill()

    # Started before the clock: the call's time holds none of it.
    limit = threading.Timer(CALL_MAX_S, stop)
    limit.daemon = True
    limit.start()
    try:
        t0 = time.perf_counter()
        p = subprocess.Popen(argv, env=env, cwd=cwd, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                             stdin=None if stdin is None else subprocess.PIPE)
        out, err = p.communicate(stdin)
        ms = (time.perf_counter() - t0) * 1000.0
    finally:
        limit.cancel()
    if late.is_set():
        raise RuntimeError(f"{argv[:5]}... still running after {CALL_MAX_S:g} s: killed\nstdout: {out[-1500:]}\n"
                           f"stderr: {err[-1500:]}")
    if p.returncode != 0:
        raise RuntimeError(f"{argv[:5]}... exited {p.returncode}\nstdout: {out[-1500:]}\n"
                           f"stderr: {err[-1500:]}")
    return ms, out


def result_of(tool: str, out: str):
    if tool == "pw":
        return json.loads(out) if out.strip() else None
    doc = json.loads(out.strip().splitlines()[-1])
    if tool in ("nv", "nvb"):
        if not doc.get("ok"):
            raise RuntimeError(f"navigera error: {doc.get('error')}")
        return doc.get("result")
    if not doc.get("success", False):
        raise RuntimeError(f"agent-browser error: {doc.get('error')}")
    data = doc.get("data") or {}
    return data.get("result", data)


class Mcp:
    """Minimal MCP stdio client (JSON-RPC, one message per line)."""

    def __init__(self, argv: list[str], env: dict, cwd: str):
        self.log = open(os.path.join(cwd, "mcp-stderr.log"), "w")
        self.p = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=self.log, env=env, cwd=cwd, text=True, bufsize=1)
        self.next_id = 0
        self.calls = 0  # tools/call requests
        self.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                    "clientInfo": {"name": "ladder", "version": "1"}})
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        self.schemas = {t["name"]: t.get("inputSchema", {}).get("properties", {})
                        for t in self.request("tools/list", {}).get("tools", [])}

    def send(self, msg: dict):
        self.p.stdin.write(json.dumps(msg) + "\n")
        self.p.stdin.flush()

    def request(self, method: str, params: dict):
        self.next_id += 1
        rid = self.next_id
        self.send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
        while True:
            line = self.p.stdout.readline()
            if not line:
                raise RuntimeError(f"MCP server exited during {method}")
            msg = json.loads(line)
            if msg.get("id") == rid:
                if "error" in msg:
                    raise RuntimeError(f"MCP {method}: {msg['error']}")
                return msg["result"]

    def tool(self, name: str, args: dict) -> tuple[float, str]:
        self.calls += 1
        t0 = time.perf_counter()
        res = self.request("tools/call", {"name": name, "arguments": args})
        ms = (time.perf_counter() - t0) * 1000.0
        text = "\n".join(c.get("text", "") for c in res.get("content", []) if c.get("type") == "text")
        if res.get("isError"):
            raise RuntimeError(f"MCP tool {name} failed: {text[:800]}")
        return ms, text

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(timeout=10)
        except Exception:
            self.p.kill()
            self.p.wait()
        self.log.close()


def mcp_json(text: str):
    """The JSON value an MCP evaluate tool printed (fenced or after a heading)."""
    m = re.search(r"```(?:json)?\n(.*?)\n```", text, re.S)
    if m:
        return json.loads(m.group(1))
    m = re.search(r"### Result\n(.*?)(?:\n### |\Z)", text, re.S)
    if m:
        return json.loads(m.group(1).strip())
    raise RuntimeError(f"no JSON result in MCP output: {text[:400]}")


def ref_for(snapshot: str, pattern: str) -> str:
    for line in snapshot.splitlines():
        if re.search(pattern, line):
            m = re.search(r"\[ref=([^\]]+)\]", line)
            if m:
                return m.group(1)
    raise RuntimeError(f"no ref for {pattern!r} in snapshot")


def uid_for(snapshot: str, pattern: str) -> str:
    for line in snapshot.splitlines():
        if re.search(pattern, line):
            m = re.search(r"uid=(\S+)", line)
            if m:
                return m.group(1)
    raise RuntimeError(f"no uid for {pattern!r} in snapshot")


def run_cli(tool: str, args, base: str, env: dict):
    s = args.session
    cwd = None
    if tool in ("nv", "nvb"):
        exe = args.navigera or os.environ["NAVIGERA"]
        chrome = args.chrome or env["CHROME_BIN"]
        start = ["start", "--chromium", chrome] + (["--own-browser"] if args.own_browser else [])

        def cmd(*a, session=s):
            return [exe, "--session", session, *a]

        def ev(js):
            return cmd("eval", js)

        if tool == "nv":
            plan = [
                ("start", cmd(*start)),
                ("goto", cmd("goto", f"{base}/page_a.html")),
                ("eval title", ev(TITLE)),
                ("eval count", ev(CARDS)),
                ("eval extract", ev(EXTRACT)),
                ("snapshot", cmd("ax")),
                ("fill", cmd("fill", "--selector", "#q", "--value", "widget")),
                ("click", cmd("click", "--selector", "#search")),
                ("eval visible", ev(VISIBLE)),
                ("screenshot", cmd("screenshot", "--path", args.shot_out)),
                ("tab new", cmd("tab-new", f"{base}/page_b.html")),
                ("eval title b", ev(TITLE)),
                ("eval rows", ev(ROWS)),
                ("snapshot b", cmd("ax")),
                ("close", cmd("quit")),
                # A second agent's session while the first one's browser is
                # still up: on the shared browser (0.6.5+) it joins it.
                ("start warm", cmd(*start, session=s + "-2")),
                ("quit warm", cmd("quit", session=s + "-2")),
            ]
        else:
            # The skill's way: known steps in one batch call, a look between.
            def batch(*lines):
                return cmd("batch", "-"), "\n".join(lines) + "\n"

            def q(text):
                return '"' + text + '"'  # the expressions and paths hold no double quotes

            plan = [
                ("start", cmd(*start)),
                ("batch goto+evals", *batch(f"goto {base}/page_a.html", f"eval {q(TITLE)}",
                                            f"eval {q(CARDS)}", f"eval {q(EXTRACT)}")),
                ("snapshot", cmd("ax")),
                ("batch fill+click+eval+shot", *batch("fill --selector #q --value widget",
                                                      "click --selector #search", f"eval {q(VISIBLE)}",
                                                      f"screenshot --path {q(args.shot_out)}")),
                ("batch tab+evals", *batch(f"tab-new {base}/page_b.html", f"eval {q(TITLE)}",
                                           f"eval {q(ROWS)}")),
                ("snapshot b", cmd("ax")),
                ("close", cmd("quit")),
            ]
            batch_values = {"batch goto+evals": {2: "eval title", 3: "eval count", 4: "eval extract"},
                            "batch fill+click+eval+shot": {3: "eval visible"},
                            "batch tab+evals": {2: "eval title b", 3: "eval rows"}}
    elif tool == "ab":
        exe = os.environ.get("AGENT_BROWSER", "agent-browser")
        env.setdefault("AGENT_BROWSER_EXECUTABLE_PATH", args.chrome or env.get("CHROME_BIN", ""))
        # Same sandbox setting every other contender launches Chrome with.
        env.setdefault("AGENT_BROWSER_ARGS", "--no-sandbox")

        def cmd(*a):
            return [exe, "--session", s, "--json", *a]

        def ev(js):
            return cmd("eval", js)

        plan = [
            ("goto", cmd("open", f"{base}/page_a.html")),  # also starts daemon + browser
            ("eval title", ev(TITLE)),
            ("eval count", ev(CARDS)),
            ("eval extract", ev(EXTRACT)),
            ("snapshot", cmd("snapshot")),
            ("fill", cmd("fill", "#q", "widget")),
            ("click", cmd("click", "#search")),
            ("eval visible", ev(VISIBLE)),
            ("screenshot", cmd("screenshot", args.shot_out)),
            ("tab new", cmd("tab", "new", f"{base}/page_b.html")),
            ("eval title b", ev(TITLE)),
            ("eval rows", ev(ROWS)),
            ("snapshot b", cmd("snapshot")),
            ("close", cmd("close")),
        ]
    else:  # pw: playwright-cli
        exe = os.environ.get("PLAYWRIGHT_CLI", "playwright-cli")
        cwd = tempfile.mkdtemp(prefix="pwcli-")
        os.makedirs(os.path.join(cwd, ".playwright"))
        with open(os.path.join(cwd, ".playwright", "cli.config.json"), "w") as f:
            json.dump({"browser": {"browserName": "chromium", "launchOptions": {
                "executablePath": args.chrome or env["CHROME_BIN"], "headless": True,
                "chromiumSandbox": False}}, "outputDir": cwd}, f)
        shot = os.path.basename(args.shot_out)

        def cmd(*a):
            return [exe, f"-s={s}", *a]

        def ev(js):
            return cmd("--raw", "eval", js)

        plan = [
            ("goto", cmd("open", f"{base}/page_a.html")),  # starts daemon + browser
            ("eval title", ev(TITLE)),
            ("eval count", ev(CARDS)),
            ("eval extract", ev(EXTRACT)),
            ("snapshot", cmd("snapshot")),
            ("fill", cmd("fill", "#q", "widget")),
            ("click", cmd("click", "#search")),
            ("eval visible", ev(VISIBLE)),
            ("screenshot", cmd("screenshot", f"--filename={shot}")),
            ("tab new", cmd("tab-new", f"{base}/page_b.html")),
            ("eval title b", ev(TITLE)),
            ("eval rows", ev(ROWS)),
            ("snapshot b", cmd("snapshot")),
            ("close", cmd("close")),
        ]

    steps, values, sizes = [], {}, {}
    # What the agent reads: each tool's default output for snapshots.
    snap_env = {k: v for k, v in env.items() if k != "NAVIGERA_OUTPUT"}
    t0 = time.perf_counter()
    for name, argv, *stdin in plan:
        if name.startswith("snapshot") and tool == "ab":
            argv = [a for a in argv if a != "--json"]
        ms, out = run(argv, snap_env if name.startswith("snapshot") else env, cwd,
                      stdin[0] if stdin else None)
        steps.append({"op": name, "ms": round(ms, 2)})
        if name.startswith("eval"):
            values[name] = result_of(tool, out)
        elif name.startswith("batch"):
            res = result_of(tool, out)
            if res.get("failed"):
                raise RuntimeError(f"batch {name} failed: {res}")
            by_step = {r["step"]: r.get("result") for r in res.get("results") or []}
            for step_no, key in batch_values[name].items():
                values[key] = by_step.get(step_no)
        elif name.startswith("snapshot"):
            sizes[name] = len(out.encode())  # a failed one exits non-zero
        elif name not in ("start", "close", "start warm", "quit warm") and tool != "pw":
            result_of(tool, out)
    calls = sum(1 for p in plan if p[0] not in EXTRA_OPS)
    return time.perf_counter() - t0, steps, values, sizes, calls


def launch_chrome(chrome: str, env: dict) -> tuple[subprocess.Popen, int]:
    """A headless Chrome with a DevTools port, for a tool that attaches to
    one: the process and its port, once the port is open."""
    profile = tempfile.mkdtemp(prefix="buagent-")
    p = subprocess.Popen([chrome, "--headless=new", "--no-sandbox", "--remote-debugging-port=0",
                          f"--user-data-dir={profile}", "about:blank"], env=env,
                         stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    ready = os.path.join(profile, "DevToolsActivePort")
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        try:
            with open(ready) as f:
                return p, int(f.readline())
        except (OSError, ValueError):
            time.sleep(0.002)
    p.kill()
    p.wait()
    raise RuntimeError("browser-use's Chrome opened no DevTools port in 30 s")


def run_bu(args, base: str, env: dict):
    exe = os.environ.get("BROWSER_USE", "browser-use")
    steps, values, sizes = [], {}, {}
    t0 = time.perf_counter()
    chrome, port = launch_chrome(args.chrome or env["CHROME_BIN"], env)
    steps.append({"op": "start", "ms": round((time.perf_counter() - t0) * 1000.0, 2)})
    # A daemon and tabs of this run's own; no marker in the page titles the
    # gate compares; no usage data, as for Chrome DevTools MCP.
    env = {**env, "BU_CDP_URL": f"http://127.0.0.1:{port}", "BU_NAME": args.session, "BH_OWNER": args.session,
           "BH_TAB_MARKER": "0", "ANONYMIZED_TELEMETRY": "false"}

    def cell(name, code):
        ms, out = run([exe], env, None, code)
        steps.append({"op": name, "ms": round(ms, 2)})
        return out

    def ev(name, expr):
        out = cell(name, f"import json\nprint(json.dumps(js({expr!r})))\n")
        values[name] = json.loads(out.strip().splitlines()[-1])

    try:
        cell("goto", f"new_tab({base + '/page_a.html'!r})\nwait_for_load()\n")
        ev("eval title", TITLE)
        ev("eval count", CARDS)
        ev("eval extract", EXTRACT)
        sizes["snapshot"] = len(cell("snapshot", BU_SNAPSHOT).encode())
        cell("fill", 'fill_input("#q", "widget")\n')
        cell("click", BU_CLICK)
        ev("eval visible", VISIBLE)
        cell("screenshot", f"capture_screenshot({args.shot_out!r})\n")
        cell("tab new", f"new_tab({base + '/page_b.html'!r})\nwait_for_load()\n")
        ev("eval title b", TITLE)
        ev("eval rows", ROWS)
        sizes["snapshot b"] = len(cell("snapshot b", BU_SNAPSHOT).encode())
        cell("close", "release_tabs()\n")
    finally:
        c0 = time.perf_counter()
        chrome.terminate()
        try:
            chrome.wait(timeout=10)
        except subprocess.TimeoutExpired:
            chrome.kill()
            chrome.wait()
        steps.append({"op": "exit", "ms": round((time.perf_counter() - c0) * 1000.0, 2)})
    calls = sum(1 for st in steps if st["op"] not in EXTRA_OPS + ("start", "exit"))
    return time.perf_counter() - t0, steps, values, sizes, calls


def run_mcp(tool: str, args, base: str, env: dict):
    chrome = args.chrome or env["CHROME_BIN"]
    cwd = tempfile.mkdtemp(prefix=f"{tool}-")
    steps, values = [], {}
    t0 = time.perf_counter()
    if tool == "pwmcp":
        exe = os.environ.get("PLAYWRIGHT_MCP", "playwright-mcp")
        argv = [exe, "--headless", "--browser", "chromium", "--executable-path", chrome,
                "--isolated", "--no-sandbox", "--output-dir", cwd]
    else:
        exe = os.environ.get("CHROME_DEVTOOLS_MCP", "chrome-devtools-mcp")
        argv = [exe, "--headless", "--executable-path", chrome, "--isolated",
                "--chrome-arg=--no-sandbox", "--no-usage-statistics"] + (["--slim"] if tool == "cdslim" else [])
    mcp = Mcp(argv, env, cwd)
    steps.append({"op": "start", "ms": round((time.perf_counter() - t0) * 1000.0, 2)})

    def step(name, tool_name, tool_args):
        ms, text = mcp.tool(tool_name, tool_args)
        steps.append({"op": name, "ms": round(ms, 2)})
        return text

    def ev(name, expr):
        fn = f"() => {expr}"
        values[name] = mcp_json(step(name, "browser_evaluate" if tool == "pwmcp" else "evaluate_script",
                                     {"function": fn}))

    snapshot = snapshot_b = ""
    try:
        if tool == "pwmcp":
            step("goto", "browser_navigate", {"url": f"{base}/page_a.html"})
            ev("eval title", TITLE)
            ev("eval count", CARDS)
            ev("eval extract", EXTRACT)
            snapshot = step("snapshot", "browser_snapshot", {})
            if "target" in mcp.schemas.get("browser_type", {}):
                # Current releases take a ref or a selector as `target`.
                step("fill", "browser_type", {"target": "#q", "text": "widget"})
                step("click", "browser_click", {"target": "#search"})
            else:
                # Older releases: refs from the snapshot only.
                box = ref_for(snapshot, r"- (textbox|searchbox)")
                step("fill", "browser_type", {"element": "search box", "ref": box, "text": "widget"})
                step("click", "browser_click", {"element": "Search button", "ref": ref_for(snapshot, r'button "Search')})
            ev("eval visible", VISIBLE)
            step("screenshot", "browser_take_screenshot", {"filename": os.path.basename(args.shot_out)})
            if "url" in mcp.schemas.get("browser_tabs", {}):
                step("tab new", "browser_tabs", {"action": "new", "url": f"{base}/page_b.html"})
            else:  # older releases: new tab, then navigate it (one logical step)
                ms1, _ = mcp.tool("browser_tabs", {"action": "new"})
                ms2, _ = mcp.tool("browser_navigate", {"url": f"{base}/page_b.html"})
                steps.append({"op": "tab new", "ms": round(ms1 + ms2, 2)})
            ev("eval title b", TITLE)
            ev("eval rows", ROWS)
            snapshot_b = step("snapshot b", "browser_snapshot", {})
            step("close", "browser_close", {})
        elif tool == "cdslim":
            def script(name, expr):
                return step(name, "evaluate", {"script": expr})  # its result, as JSON

            step("goto", "navigate", {"url": f"{base}/page_a.html"})
            for name, expr in (("eval title", TITLE), ("eval count", CARDS), ("eval extract", EXTRACT)):
                values[name] = json.loads(script(name, expr))
            snapshot = script("snapshot", PAGE_TEXT)
            script("fill", JS_FILL)
            script("click", JS_CLICK)
            values["eval visible"] = json.loads(script("eval visible", VISIBLE))
            step("screenshot", "screenshot", {"filePath": args.shot_out})
            step("tab new", "navigate", {"url": f"{base}/page_b.html"})
            values["eval title b"] = json.loads(script("eval title b", TITLE))
            values["eval rows"] = json.loads(script("eval rows", ROWS))
            snapshot_b = script("snapshot b", PAGE_TEXT)
        else:
            # 1.10 defaults to --page-id-routing: page tools need a pageId.
            page = {"id": None}

            def selected(text):
                m = re.search(r"^(\d+): .*\[selected\]", text, re.M)
                if m:
                    page["id"] = int(m.group(1))

            def cd(name, tool_name, tool_args):
                if "pageId" in mcp.schemas.get(tool_name, {}) and page["id"] is not None:
                    tool_args = {**tool_args, "pageId": page["id"]}
                text = step(name, tool_name, tool_args)
                selected(text)
                return text

            def cdev(name, expr):
                values[name] = mcp_json(cd(name, "evaluate_script", {"function": f"() => {expr}"}))

            if "pageId" in mcp.schemas.get("navigate_page", {}):
                selected(step("list pages", "list_pages", {}))
            cd("goto", "navigate_page", {"type": "url", "url": f"{base}/page_a.html"})
            cdev("eval title", TITLE)
            cdev("eval count", CARDS)
            cdev("eval extract", EXTRACT)
            snapshot = cd("snapshot", "take_snapshot", {})
            cd("fill", "fill", {"uid": uid_for(snapshot, r"textbox|searchbox"), "value": "widget"})
            cd("click", "click", {"uid": uid_for(snapshot, r'button "Search')})
            cdev("eval visible", VISIBLE)
            cd("screenshot", "take_screenshot", {"filePath": args.shot_out})
            cd("tab new", "new_page", {"url": f"{base}/page_b.html"})
            cdev("eval title b", TITLE)
            cdev("eval rows", ROWS)
            snapshot_b = cd("snapshot b", "take_snapshot", {})
    finally:
        c0 = time.perf_counter()
        mcp.close()
        steps.append({"op": "close" if tool != "pwmcp" else "exit", "ms": round((time.perf_counter() - c0) * 1000.0, 2)})
    extra_calls = sum(1 for st in steps if st["op"] in EXTRA_OPS)
    return (time.perf_counter() - t0, steps, values,
            {"snapshot": len(snapshot.encode()), "snapshot b": len(snapshot_b.encode())},
            mcp.calls - extra_calls)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--tool", choices=["nv", "nvb", "ab", "pw", "pwmcp", "cdmcp", "cdslim", "bu"], required=True)
    ap.add_argument("--navigera", default="", help="navigera binary (default $NAVIGERA)")
    ap.add_argument("--own-browser", action="store_true",
                    help="navigera: `start --own-browser` instead of the shared browser")
    ap.add_argument("--extract-out", required=True)
    ap.add_argument("--shot-out", required=True)
    ap.add_argument("--chrome", help="browser binary (default $CHROME_BIN)")
    ap.add_argument("--session", default=f"ladder-{os.getpid()}")
    args = ap.parse_args()

    base = os.environ["LADDER_BASE"]
    env = dict(os.environ)
    if args.tool in ("pwmcp", "cdmcp", "cdslim"):
        total, steps, values, sizes, calls = run_mcp(args.tool, args, base, env)
    elif args.tool == "bu":
        total, steps, values, sizes, calls = run_bu(args, base, env)
    else:
        total, steps, values, sizes, calls = run_cli(args.tool, args, base, env)
    # The canonical session's wall leaves the extra steps out, so it stays
    # comparable with runs that had none.
    wall = total - sum(st["ms"] for st in steps if st["op"] in EXTRA_OPS) / 1000.0
    with open(args.extract_out, "w", encoding="utf-8") as f:
        json.dump(values.get("eval extract"), f)
    counts = {
        "title_a": values.get("eval title"),
        "cards_a": values.get("eval count"),
        "visible": values.get("eval visible"),
        "title_b": values.get("eval title b"),
        "rows_b": values.get("eval rows"),
    }
    print(json.dumps({"tool": args.tool, "wall_s": wall, "total_wall_s": total, "calls": calls,
                      "steps": steps,
                      "snapshot_bytes": sizes.get("snapshot", 0),
                      "snapshot_b_bytes": sizes.get("snapshot b", 0), "counts": counts,
                      "extract_out": args.extract_out}))
    return 0


if __name__ == "__main__":
    sys.exit(main())
