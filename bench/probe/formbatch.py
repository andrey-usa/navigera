#!/usr/bin/env python3
"""form-batch probe: the bench's flow (untimed reset, rest 150 ms + a frame
offset, one timed call), arms paired within each rep in a shuffled order:
navigera `batch` on the shared browser, on its own browser, agent-browser
`batch --bail`, and navigera's four steps as single calls. navigera writes
one line per CDP command to NV_T (start, duration, method). Prints medians
as ::notice lines and writes the traces to --out."""
import argparse, functools, http.server, json, os, random, statistics as st, subprocess, sys, threading, time
from collections import defaultdict
from pathlib import Path

ap = argparse.ArgumentParser()
if len(sys.argv) > 2 and sys.argv[1] == "--summarize":
    SUMMARIZE = sys.argv[2:]
else:
    SUMMARIZE = None
ap.add_argument("--navigera", required=not SUMMARIZE)
ap.add_argument("--agent-browser", default="")
ap.add_argument("--reps", type=int, default=30)
ap.add_argument("--out", required=not SUMMARIZE)
ap.add_argument("--fixtures", required=not SUMMARIZE)
ap.add_argument("--file-url", action="store_true", help="file:// instead of a local http server")
a = ap.parse_args([] if SUMMARIZE else None)
def notice(title, lines):
    msg = "%0A".join(l.replace("%", "%25") for l in lines)
    print(f"::notice title={title}::{msg}", flush=True)

def timeline(path, start, end):
    rows = [l.rstrip("\n").split(" ", 5) for l in open(path)]
    rows.sort(key=lambda r: int(r[0]))
    reps, cur = [], None
    for r in rows:
        if r[2] == "MARK" and r[4] == start: cur = {"t0": int(r[0]), "cmds": []}
        elif r[2] == "MARK" and r[4] == end and cur: cur["tot"] = (int(r[0]) - cur["t0"]) / 1000; reps.append(cur); cur = None
        elif cur and r[2] in ("send", "post"): cur["cmds"].append(r)
    # the most common command sequence
    seqs = defaultdict(list)
    for x in reps: seqs[tuple((r[2], r[4], r[5][:40]) for r in x["cmds"])].append(x)
    seq, xs = max(seqs.items(), key=lambda kv: len(kv[1]))
    lines = [f"{start}..{end}: {len(xs)}/{len(reps)} reps share this sequence; total median {st.median(x['tot'] for x in xs):.2f} ms"]
    for k, c in enumerate(seq):
        s = st.median((int(x["cmds"][k][0]) - x["t0"]) / 1000 for x in xs)
        d = st.median(int(x["cmds"][k][1]) / 1000 for x in xs)
        lines.append(f"{k:2d} +{s:6.2f} dur {d:5.2f} {c[0]} {c[1]} {c[2]}")
    return lines

if SUMMARIZE:
    for f in SUMMARIZE:
        l = timeline(f, "B-start", "B-end"); print("\n".join(l)); notice(f"batch per command: {Path(f).name}", l)
    sys.exit(0)
out = Path(a.out); out.mkdir(parents=True, exist_ok=True)
if a.file_url:
    url = f"file://{Path(a.fixtures).resolve()}/page_a.html"
else:
    class Quiet(http.server.SimpleHTTPRequestHandler):
        def log_message(self, *args): pass
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=a.fixtures))
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{srv.server_address[1]}/page_a.html"
base = dict(os.environ); base.pop("NAVIGERA_OUTPUT", None); base.pop("NAVIGERA_SHARED_BROWSER", None)
chrome = os.environ.get("CHROME_BIN", "")
arms = {
    "nv-shared": dict(base, NV_T=str(out / "nv-shared.txt")),
    "nv-own": dict(base, NV_T=str(out / "nv-own.txt"), NAVIGERA_SHARED_BROWSER="0"),
    "nv-singles": dict(base, NV_T=str(out / "nv-singles.txt")),
}
if a.agent_browser:
    arms["ab"] = dict(base, AGENT_BROWSER_EXECUTABLE_PATH=chrome, AGENT_BROWSER_ARGS="--no-sandbox")
for k in arms:
    if "NV_T" in arms[k] and os.path.exists(arms[k]["NV_T"]): os.remove(arms[k]["NV_T"])
sess = {k: f"fb-{k}-{os.getpid()}" for k in arms}
# nv-shared and nv-singles share one browser host; each has its own session.

def mark(arm, m):
    p = arms[arm].get("NV_T")
    if p:
        with open(p, "a") as f: f.write(f"{time.time_ns() // 1000} 0 MARK 0 {m}\n")

def run(arm, argv, stdin=None):
    exe = a.agent_browser if arm == "ab" else a.navigera
    t = time.perf_counter()
    p = subprocess.run([exe, "--session", sess[arm], *argv], input=stdin, capture_output=True, text=True, env=arms[arm])
    ms = (time.perf_counter() - t) * 1000
    if p.returncode:
        sys.exit(f"{arm} {argv} failed: {p.stdout[-400:]} {p.stderr[-400:]}")
    return ms, p.stdout

RESET = "(() => { document.getElementById('status').textContent=''; window.__placed=0; return 1 })()"
STATUS = "(() => document.getElementById('status').textContent)()"
LINES = "fill --selector #cust --value ada\nfill --selector #qty --value 2\nclick --selector #place\neval \"" + STATUS + "\"\n"
for arm in arms:
    if arm == "ab":
        run(arm, ["--json", "open", url])
    else:
        run(arm, ["start"]); run(arm, ["goto", url])
res = defaultdict(list)
rng = random.Random(7)
for rep in range(a.reps):
    jit = rng.random() / 60
    order = list(arms); rng.shuffle(order)
    for arm in order:
        run(arm, ["eval", RESET]); time.sleep(0.15 + jit)
        if arm == "ab":
            ms, o = run(arm, ["batch", "--bail", "fill #cust ada", "fill #qty 2", "click #place", "get text #status"])
            assert "placed: ada x 2" in o, o
            res["ab batch"].append(ms)
        elif arm == "nv-singles":
            tot = 0
            for name, argv in (("fill1", ["fill", "--selector", "#cust", "--value", "ada"]),
                               ("fill2", ["fill", "--selector", "#qty", "--value", "2"]),
                               ("click", ["click", "--selector", "#place"]),
                               ("eval", ["eval", STATUS])):
                if name != "fill1": time.sleep(0.15 + jit)
                mark(arm, f"{name}-start"); ms, o = run(arm, argv); mark(arm, f"{name}-end")
                res[f"nv single {name}"].append(ms); tot += ms
            assert "placed: ada x 2" in o, o
            res["nv singles sum"].append(tot)
        else:
            mark(arm, "B-start"); ms, o = run(arm, ["batch", "-"], LINES); mark(arm, "B-end")
            assert "placed: ada x 2" in o, o
            res[f"{arm} batch"].append(ms)
for arm in arms:
    run(arm, ["close"] if arm == "ab" else ["quit"])

def notice(title, lines):
    msg = "%0A".join(l.replace("%", "%25") for l in lines)
    print(f"::notice title={title}::{msg}", flush=True)

summary = [f"{k}: median {st.median(v):.2f} ms, mean {st.mean(v):.2f}, n {len(v)}" for k, v in res.items()]
if "ab batch" in res:
    for k in ("nv-shared batch", "nv-own batch"):
        d = [x - y for x, y in zip(res[k], res["ab batch"])]
        summary.append(f"{k} - ab batch paired: median {st.median(d):+.2f} ms, nv faster {sum(x < 0 for x in d)}/{len(d)}")
print("\n".join(summary)); notice("form-batch medians", summary)
json.dump(res, open(out / "times.json", "w"))

def timeline(path, start, end):
    rows = [l.rstrip("\n").split(" ", 5) for l in open(path)]
    rows.sort(key=lambda r: int(r[0]))
    reps, cur = [], None
    for r in rows:
        if r[2] == "MARK" and r[4] == start: cur = {"t0": int(r[0]), "cmds": []}
        elif r[2] == "MARK" and r[4] == end and cur: cur["tot"] = (int(r[0]) - cur["t0"]) / 1000; reps.append(cur); cur = None
        elif cur and r[2] in ("send", "post"): cur["cmds"].append(r)
    # the most common command sequence
    seqs = defaultdict(list)
    for x in reps: seqs[tuple((r[2], r[4], r[5][:40]) for r in x["cmds"])].append(x)
    seq, xs = max(seqs.items(), key=lambda kv: len(kv[1]))
    lines = [f"{start}..{end}: {len(xs)}/{len(reps)} reps share this sequence; total median {st.median(x['tot'] for x in xs):.2f} ms"]
    for k, c in enumerate(seq):
        s = st.median((int(x["cmds"][k][0]) - x["t0"]) / 1000 for x in xs)
        d = st.median(int(x["cmds"][k][1]) / 1000 for x in xs)
        lines.append(f"{k:2d} +{s:6.2f} dur {d:5.2f} {c[0]} {c[1]} {c[2]}")
    return lines

for arm in ("nv-shared", "nv-own"):
    l = timeline(arms[arm]["NV_T"], "B-start", "B-end"); print("\n".join(l)); notice(f"{arm} batch per command", l)
for name in ("fill2", "click", "eval"):
    l = timeline(arms["nv-singles"]["NV_T"], f"{name}-start", f"{name}-end"); print("\n".join(l)); notice(f"nv single {name} per command", l)
