#!/usr/bin/env python3
"""navigera's own `ax` on a fresh document, phase by phase (experiment).

Per fresh page_a (CLI goto, a 150 ms rest), three `ax` calls, each timed
by the client (the CLI process's wall) and by the session's experiment
lines (NV_EXP_AXT: the page call, parse, print). Everything else = wall -
(page + parse + print): the CLI's start, the request, the session's own
work before and after the snapshot, the output.

    nvax.py NAVIGERA FIXTURES DOCS -- START_ARGS...
"""
import functools
import http.server
import os
import statistics
import subprocess
import sys
import tempfile
import threading
import time

nv, fixtures, docs = sys.argv[1], sys.argv[2], int(sys.argv[3])
start_args = sys.argv[sys.argv.index("--") + 1:]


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
url = f"http://127.0.0.1:{srv.server_address[1]}/page_a.html"

axt = os.path.join(tempfile.mkdtemp(), "axt.log")
env = dict(os.environ, NV_EXP_AXT=axt, NAVIGERA_SESSION="nvax")
env.pop("NAVIGERA_OUTPUT", None)


def run(*args):
    t0 = time.perf_counter()
    p = subprocess.run([nv, *args], env=env, capture_output=True, text=True)
    ms = (time.perf_counter() - t0) * 1000
    if p.returncode:
        sys.exit(f"{args}: {p.returncode} {p.stderr[-2000:]}")
    return ms, p.stdout


run("start", *start_args)
rows = []
for d in range(docs + 1):
    run("goto", url)
    time.sleep(0.15)
    for k in (1, 2, 3):
        before = os.path.getsize(axt) if os.path.exists(axt) else 0
        wall, out = run("ax")
        with open(axt) as f:
            f.seek(before)
            line = f.read().strip().splitlines()[-1]
        ph = dict(kv.split("=") for kv in line.split()[1:])
        page, parse, prt = float(ph["page"]), float(ph["parse"]), float(ph["print"])
        row = dict(doc=d, call=k, wall=wall, page=page, parse=parse, print=prt,
                   other=wall - page - parse - prt, bytes=int(ph["bytes"]), out=len(out))
        if d:
            rows.append(row)
        print(" ".join(f"{a}={b:.3f}" if isinstance(b, float) else f"{a}={b}" for a, b in row.items()))
run("quit")
print(f"\nnavigera ax, medians over {docs} fresh documents, ms")
for k in (1, 2, 3):
    rs = [r for r in rows if r["call"] == k]
    m = {f: statistics.median(r[f] for r in rs) for f in ("wall", "page", "parse", "print", "other")}
    line = (f"ax call {k}: wall {m['wall']:.2f} = page {m['page']:.2f} + parse {m['parse']:.2f} "
            f"+ print {m['print']:.2f} + other {m['other']:.2f} (answer {rs[0]['bytes']} B, output {rs[0]['out']} B)")
    print(line)
    if os.environ.get("GITHUB_ACTIONS"):
        print(f"::notice title=nvax::{line}")
