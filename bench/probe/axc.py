#!/usr/bin/env python3
"""navigera's `ax` on freshly loaded documents, one build, one engine, one page (experiment).

Per document: CLI goto, a 150 ms rest, three `ax` calls, each timed by the
client (the CLI process's wall) and, where the session writes NV_EXP_AXT
lines (the WebDriver engines with bench/probe/axt.patch), by phase: the
page call, parse, print. Rows go to OUT as JSON lines.

    axc.py NAVIGERA FIXTURES PAGE DOCS TAG OUT -- START_ARGS...
    axc.py compare OUT        (medians and the shift per tag pair)
"""
import functools
import http.server
import json
import os
import random
import statistics
import subprocess
import sys
import tempfile
import threading
import time


def notice(line):
    print(line)
    if os.environ.get("GITHUB_ACTIONS"):
        print(f"::notice title=axc::{line}")


def hl_shift(a, b, reps=1000):
    """Hodges-Lehmann shift b - a and a bootstrap 95% interval."""
    def hl(x, y):
        return statistics.median(j - i for i in x for j in y)
    rnd = random.Random(7)
    boots = sorted(hl(rnd.choices(a, k=len(a)), rnd.choices(b, k=len(b))) for _ in range(reps))
    return hl(a, b), boots[int(0.025 * reps)], boots[int(0.975 * reps)]


def compare(out):
    rows = [json.loads(l) for l in open(out)]
    keys = sorted({(r["engine"], r["page"], r["call"]) for r in rows})
    for eng, page, call in keys:
        sel = [r for r in rows if (r["engine"], r["page"], r["call"]) == (eng, page, call)]
        for field in ("wall", "print"):
            a = [r[field] for r in sel if r["tag"] == "base" and r.get(field) is not None]
            b = [r[field] for r in sel if r["tag"] == "new" and r.get(field) is not None]
            if len(a) < 5 or len(b) < 5:
                continue
            s, lo, hi = hl_shift(a, b)
            notice(f"{eng} {page} ax call {call} {field}: base {statistics.median(a):.2f} new "
                   f"{statistics.median(b):.2f} ms median (n {len(a)}/{len(b)}), shift {s:+.2f} "
                   f"(95% {lo:+.2f}..{hi:+.2f})")


if sys.argv[1] == "compare":
    compare(sys.argv[2])
    sys.exit()

nv, fixtures, page, docs, tag, out = sys.argv[1:7]
docs = int(docs)
start_args = sys.argv[sys.argv.index("--") + 1:]
engine = start_args[start_args.index("--engine") + 1] if "--engine" in start_args else "chrome"


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *a):
        pass


class Server(http.server.ThreadingHTTPServer):
    def server_bind(self):  # no getfqdn (slow on some runners)
        import socketserver
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


srv = Server(("127.0.0.1", 0), functools.partial(Quiet, directory=fixtures))
threading.Thread(target=srv.serve_forever, daemon=True).start()
url = f"http://127.0.0.1:{srv.server_address[1]}/{page}.html"

axt = os.path.join(tempfile.mkdtemp(), "axt.log")
env = dict(os.environ, NV_EXP_AXT=axt, NAVIGERA_SESSION=f"axc-{tag}")
env.pop("NAVIGERA_OUTPUT", None)


def run(*args):
    t0 = time.perf_counter()
    p = subprocess.run([nv, *args], env=env, capture_output=True, text=True)
    ms = (time.perf_counter() - t0) * 1000
    if p.returncode:
        sys.exit(f"{args}: {p.returncode} {p.stderr[-2000:]}")
    return ms, p.stdout


run("start", *start_args)
with open(out, "a") as f:
    for d in range(docs + 1):
        run("goto", url)
        time.sleep(0.15)
        for k in (1, 2, 3):
            before = os.path.getsize(axt) if os.path.exists(axt) else 0
            wall, text = run("ax")
            row = dict(tag=tag, engine=engine, page=page, doc=d, call=k, wall=wall, out=len(text),
                       page_call=None, parse=None, print=None)
            if os.path.exists(axt) and os.path.getsize(axt) > before:
                with open(axt) as a:
                    a.seek(before)
                    ph = dict(kv.split("=") for kv in a.read().strip().splitlines()[-1].split()[1:])
                row.update(page_call=float(ph["page"]), parse=float(ph["parse"]), print=float(ph["print"]))
            if d:  # the session's first document warms the browser
                f.write(json.dumps(row) + "\n")
run("quit")
print(f"{tag} {engine} {page}: {docs} documents written to {out}")
