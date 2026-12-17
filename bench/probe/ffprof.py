"""Where a Firefox snapshot's first reads of a document go (experiment-70).

The bench's ops stage: navigera's Firefox snapshot-first 18.8 ms and
snapshot-again 16.1 against Vibium's 11.8 and 10.0, while a snapshot after
other ops is 10.2 against 9.3. This runs both tools in the bench's flow
under Firefox's own profiler and records each call's window, so the
profile can say what Firefox did in it (ffprof_read.py).

Sessions (each its own Firefox):
  nv       navigera, the bench's warm-up, then cycles rotating three arms:
           nv-ax     navigera `ax` (compact output, as the bench reads)
           nv-walk   navigera's snapshot walk + JSON.stringify by `eval`
           vib-walk  Vibium's a11yTree page function by `eval` (taken
                     from the installed Vibium binary), same page
  vib      Vibium (bench/ladder/contenders/firefox_library.mjs), the same
           warm-up, then cycles of its a11yTree (vib-api)
A cycle: goto page_a, rest 0.15 s, call #1, rest 0.15 s, #2, rest 0.15 s,
#3, rest 1 s, #4, rest 0.15 s, #5 (the bench rests 0.15 s before a call).

Usage: ffprof.py <navigera> <base url> <cycles> <firefox> <tag> <out.jsonl>
<firefox> is the binary each tool launches (a wrapper that turns the
profiler on, or the plain one for a control); tag names the run.
"""
import json, os, re, subprocess, sys, time

exe, base, cycles, firefox, tag, out_path = sys.argv[1:7]
cycles = int(cycles)
here = os.path.dirname(os.path.abspath(__file__))
page = f"{base}/page_a.html"
REST = 0.15
PLAN = [REST, REST, REST, 1.0, REST]  # rest before each call of a cycle

walk_src = open(os.path.join(here, "..", "..", "src", "wd", "snapshot.js")).read().strip()
NV_WALK = "() => JSON.stringify((" + walk_src + ")(400000)).length"


def vibium_page_function():
    """Vibium's a11yTree page function, read from its installed binary."""
    pkg = os.path.join(here, "..", "ladder", "node_modules", "@vibium")
    for d in sorted(os.listdir(pkg)) if os.path.isdir(pkg) else []:
        b = os.path.join(pkg, d, "bin", "vibium")
        if os.path.exists(b):
            data = open(b, "rb").read().decode("latin-1")
            start = data.find("(interestingOnly, rootSelector) => {")
            if start < 0:
                continue
            # Braces counted outside strings and comments (its regex
            # literals hold none).
            depth, i, quote = 0, data.index("{", start), None
            while i < len(data):
                c = data[i]
                if quote:
                    if c == "\\":
                        i += 1
                    elif c == quote:
                        quote = None
                elif c in "'\"`":
                    quote = c
                elif data.startswith("//", i):
                    i = data.index("\n", i)
                    continue
                elif data.startswith("/*", i):
                    i = data.index("*/", i) + 2
                    continue
                elif c == "{":
                    depth += 1
                elif c == "}":
                    depth -= 1
                    if depth == 0:
                        return data[start:i + 1]
                i += 1
    return None


VIB_FN = vibium_page_function()
VIB_WALK = f"() => String(({VIB_FN})(true, null)).length" if VIB_FN else None
env = {k: v for k, v in os.environ.items() if k != "NAVIGERA_OUTPUT"}
env["NAVIGERA_SHARED_BROWSER"] = "0"
env["NV_EXP_CLOSE_WAIT_S"] = "240"
rows = []


def now_ms():
    return time.time() * 1000.0


class Nav:
    def __init__(self):
        self.s = f"ffprof-{tag}-{time.monotonic_ns()}"
        self.run("start", "--engine", "firefox", "--executable", firefox)

    def run(self, *a):
        t0 = now_ms()
        r = subprocess.run([exe, "--session", self.s, *a], capture_output=True, text=True, env=env)
        t1 = now_ms()
        if r.returncode != 0:
            raise SystemExit(f"{a[0]} failed: {r.stdout[-400:]} {r.stderr[-400:]}")
        return t0, t1, r.stdout

    def goto(self):
        self.run("goto", page)

    def call(self, arm):
        if arm == "nv-ax":
            t0, t1, out = self.run("ax")
        elif arm == "nv-walk":
            t0, t1, out = self.run("eval", NV_WALK)
        else:
            t0, t1, out = self.run("eval", VIB_WALK)
        return t0, t1, len(out)

    def warm(self):
        # The bench's ops before its snapshot cells, on page_a.
        self.goto()
        self.run("eval", "(() => document.querySelector('h1').textContent)()")
        self.run("fill", "--selector", "#q", "--value", "lamp")
        self.run("click", "--selector", "#search")
        for _ in range(3):
            self.run("ax")

    def close(self):
        subprocess.run([exe, "--session", self.s, "quit"], capture_output=True, env=env, timeout=300)


class Vib:
    def __init__(self):
        lib = os.path.join(here, "..", "ladder", "contenders", "firefox_library.mjs")
        venv = dict(os.environ)
        self.p = subprocess.Popen(["node", lib, "vibium"], stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, text=True, cwd=os.path.dirname(lib), env=venv)
        first = json.loads(self.p.stdout.readline())
        if not first.get("ok"):
            raise SystemExit(f"vibium start failed: {first}")
        self.started = first

    def req(self, **r):
        t0 = now_ms()
        self.p.stdin.write(json.dumps(r) + "\n")
        self.p.stdin.flush()
        ans = json.loads(self.p.stdout.readline())
        t1 = now_ms()
        if not ans.get("ok"):
            raise SystemExit(f"vibium {r['op']} failed: {ans}")
        return t0, t1, ans.get("value")

    def goto(self):
        self.req(op="goto", url=page)

    def call(self, arm):
        t0, t1, v = self.req(op="snapshot")
        return t0, t1, len(v or "")

    def warm(self):
        self.goto()
        self.req(op="eval", expr="document.querySelector('h1').textContent")
        self.req(op="fill", selector="#q", value="lamp")
        self.req(op="click", selector="#search")
        for _ in range(3):
            self.req(op="snapshot")

    def close(self):
        # Vibium's stop ends Firefox before a profiled one has written its
        # profile: Firefox quits by itself on SIGTERM, so it gets that first.
        r = subprocess.run(["pgrep", "-f", "firefox-bin"], capture_output=True, text=True)
        for pid in r.stdout.split():
            try:
                cmd = open(f"/proc/{pid}/cmdline", "rb").read()
            except OSError:
                continue
            if b"-contentproc" not in cmd:
                subprocess.run(["kill", "-TERM", pid])
        wait_firefox_gone()
        try:
            self.p.stdin.close()
        except OSError:
            pass
        try:
            self.p.wait(timeout=30)
        except subprocess.TimeoutExpired:
            self.p.kill()
            self.p.wait()


def wait_firefox_gone(limit=300):
    """Until the session's Firefox has quit (a profiled one writes its
    profile as it quits): the next session starts on a quiet machine."""
    end = time.time() + limit
    while time.time() < end:
        if subprocess.run(["pgrep", "-f", "firefox-bin"], capture_output=True).returncode != 0:
            return
        time.sleep(0.5)
    print("::warning title=ffprof::a Firefox was still running 300 s after its session closed")


def session(kind, arms):
    b = Nav() if kind == "nv" else Vib()
    started = now_ms()
    try:
        b.warm()
        for c in range(cycles):
            for arm in arms:
                b.goto()
                for k, rest in enumerate(PLAN):
                    time.sleep(rest)
                    t0, t1, n = b.call(arm)
                    rows.append({"tag": tag, "session": kind, "arm": arm, "cycle": c, "call": k + 1,
                                 "t0": round(t0, 3), "t1": round(t1, 3), "wall": round(t1 - t0, 3), "out": n})
    finally:
        closing = now_ms()
        b.close()
        wait_firefox_gone()
        rows.append({"tag": tag, "session": kind, "mark": "span", "t0": started, "t1": closing})


nv_arms = ["nv-ax", "nv-walk"] + (["vib-walk"] if VIB_WALK else [])
if not VIB_WALK:
    print("::warning title=ffprof::Vibium's page function not found in its binary: vib-walk not run")
session("nv", nv_arms)
session("vib", ["vib-api"])
with open(out_path, "w") as f:
    for r in rows:
        f.write(json.dumps(r) + "\n")
# Walls, medians by arm and call (the profile split is ffprof_read.py's).
import statistics
cells = {}
for r in rows:
    if "arm" in r:
        cells.setdefault((r["arm"], r["call"]), []).append(r["wall"])
for arm in nv_arms + ["vib-api"]:
    parts = [f"#{k} {statistics.median(cells[(arm, k)]):.1f}" for k in range(1, len(PLAN) + 1) if (arm, k) in cells]
    print(f"::notice title=ffprof {tag} {arm} wall ms n={cycles}::" + " ".join(parts))
