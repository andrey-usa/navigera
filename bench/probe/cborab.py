#!/usr/bin/env python3
"""navigera on the shared browser (the default path), builds and pipe codecs side by side (experiment).

Each arm is a navigera binary plus environment; each arm gets its own session
directory (XDG_RUNTIME_DIR), so its sessions share one browser host of their
own. One untimed session per arm launches that host. Then, per round and page,
one fresh session per arm, in an order that cycles through every permutation:

    start, goto, ax (first read of the document), ax (repeat), click, screenshot, quit

Each CLI call is timed by its wall. Rows go to OUT as JSON lines; answers
(both ax texts, the PNG) are hashed per arm and page, so `compare` can say
whether the arms printed the same thing; each arm's first ax texts per page
are kept in OUT.answers/.

    cborab.py run OUT ROUNDS PAGES FIXTURES CHROME ARM=BIN[:VAR=VAL,...] ...
    cborab.py compare OUT [BASE]     (medians, shift vs BASE, paired wins)
"""
import functools
import hashlib
import http.server
import itertools
import json
import os
import random
import re
import statistics
import subprocess
import sys
import tempfile
import threading
import time

CLICK = {"page_a": "#place", "page_b": "h1", "page_c": "#more"}
STEPS = ("start", "goto", "ax1", "ax2", "click", "shot", "quit")


def notice(line):
    print(line, flush=True)
    if os.environ.get("GITHUB_ACTIONS"):
        print(f"::notice title=cborab::{line}", flush=True)


def hl_shift(a, b, reps=1000):
    """Hodges-Lehmann shift b - a and a bootstrap 95% interval."""
    def hl(x, y):
        return statistics.median(j - i for i in x for j in y)
    rnd = random.Random(7)
    boots = sorted(hl(rnd.choices(a, k=len(a)), rnd.choices(b, k=len(b))) for _ in range(reps))
    return hl(a, b), boots[int(0.025 * reps)], boots[int(0.975 * reps)]


def compare(out, base="base"):
    rows = [json.loads(l) for l in open(out)]
    runs = [r for r in rows if r.get("kind") == "step"]
    answers = [r for r in rows if r.get("kind") == "answer"]
    arms = list(dict.fromkeys(r["arm"] for r in runs))
    pages = list(dict.fromkeys(r["page"] for r in runs))
    # Refs come from the renderer's node ids, which differ from load to load
    # over http (same binary too): the text without them is what must match.
    for page in pages:
        got = {r["arm"]: r for r in answers if r["page"] == page}
        same = lambda *keys: len({tuple(r[k] for k in keys) for r in got.values()}) == 1
        notice(f"{page} answers ({', '.join(got)}): ax text without refs "
               + ("the same" if same("ax1_bare", "ax2_bare") else "DIFFERS")
               + ", with refs " + ("the same" if same("ax1", "ax2") else "differs")
               + ", PNG " + ("the same" if same("png") else "DIFFERS")
               + f"; ax {next(iter(got.values()))['ax1_bytes']} bytes")
    # Every cell is printed; one annotation per page and arm (GitHub keeps
    # 10 a step) carries the shifts.
    for page in pages:
        short = {a: [] for a in arms if a != base}
        for step in STEPS:
            cell = {a: {r["round"]: r["wall"] for r in runs if (r["arm"], r["page"], r["step"]) == (a, page, step)}
                    for a in arms}
            med = "  ".join(f"{a} {statistics.median(cell[a].values()):.1f}" for a in arms if cell[a])
            line = f"{page} {step}: {med} ms median"
            if base in cell and cell[base]:
                for a in short:
                    if not cell[a]:
                        continue
                    x, y = list(cell[base].values()), list(cell[a].values())
                    s, lo, hi = hl_shift(x, y)
                    paired = [k for k in cell[base] if k in cell[a]]
                    wins = sum(cell[a][k] < cell[base][k] for k in paired)
                    line += f"; {a} vs {base} {s:+.1f} (95% {lo:+.1f}..{hi:+.1f}), faster {wins}/{len(paired)}"
                    if step not in ("start", "quit"):
                        short[a].append(f"{step} {statistics.median(x):.1f}->{statistics.median(y):.1f} "
                                        f"{s:+.1f} ({lo:+.1f}..{hi:+.1f}) {wins}/{len(paired)}")
            print(line, flush=True)
        for a, parts in short.items():
            if parts:
                notice(f"{page} {a} vs {base}, ms median, HL shift (95%), faster: " + "; ".join(parts))


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *a):
        pass


class Server(http.server.ThreadingHTTPServer):
    def server_bind(self):  # no getfqdn (about 35 s on GitHub's macOS runners)
        import socketserver
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


def main():
    out, rounds, pages, fixtures, chrome = sys.argv[2:7]
    rounds, pages = int(rounds), pages.split(",")
    arms = {}
    for spec in sys.argv[7:]:
        name, rest = spec.split("=", 1)
        binary, _, extra = rest.partition(":")
        env = dict(os.environ)
        env.pop("NAVIGERA_OUTPUT", None)
        # Its own session directory: its own browser host. Short, so the socket path fits.
        env["XDG_RUNTIME_DIR"] = tempfile.mkdtemp(prefix=f"cb-{name}-", dir="/tmp")
        # Sessions of one arm come seconds apart: keep its host's browser up between them.
        env["NAVIGERA_SHARED_GRACE_S"] = "600"
        for kv in filter(None, extra.split(",")):
            k, v = kv.split("=", 1)
            env[k] = v
        arms[name] = (binary, env)

    srv = Server(("127.0.0.1", 0), functools.partial(Quiet, directory=fixtures))
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    base_url = f"http://127.0.0.1:{srv.server_address[1]}"
    shot_dir = tempfile.mkdtemp(prefix="cb-shot-")

    starts = []

    def run(arm, session, *args):
        binary, env = arms[arm]
        starts.append(time.time() * 1000)
        t0 = time.perf_counter()
        p = subprocess.run([binary, *args], env=dict(env, NAVIGERA_SESSION=session),
                           capture_output=True, text=True, timeout=180)
        ms = (time.perf_counter() - t0) * 1000
        if p.returncode:
            sys.exit(f"{arm} {args}: exit {p.returncode}\n{p.stdout[-1500:]}\n{p.stderr[-3000:]}")
        return ms, p.stdout

    def session(arm, page, n):
        name = f"cb{n}"
        shot = os.path.join(shot_dir, f"{arm}-{page}.png")
        steps = [("start", ["start", "--chromium", chrome]),
                 ("goto", ["goto", f"{base_url}/{page}.html"]),
                 ("ax1", ["ax"]), ("ax2", ["ax"]),
                 ("click", ["click", "--selector", CLICK[page]]),
                 ("shot", ["screenshot", "--path", shot]),
                 ("quit", ["quit"])]
        walls, texts, at = {}, {}, {}
        for step, args in steps:
            walls[step], texts[step] = run(arm, name, *args)
            at[step] = starts[-1]
        return walls, texts, shot, at

    for arm in arms:  # launches the arm's host; not timed
        session(arm, pages[0], 0)
    orders = list(itertools.permutations(arms))
    seen = set()
    n = 0
    with open(out, "a") as f:
        for k in range(rounds):
            for page in pages:
                for arm in orders[(k + pages.index(page)) % len(orders)]:
                    n += 1
                    walls, texts, shot, at = session(arm, page, n)
                    for step in STEPS:
                        f.write(json.dumps(dict(kind="step", arm=arm, page=page, round=k, step=step,
                                                wall=round(walls[step], 3), at=round(at[step], 3))) + "\n")
                    if (arm, page) not in seen:
                        seen.add((arm, page))
                        keep = out + ".answers"
                        os.makedirs(keep, exist_ok=True)
                        for step in ("ax1", "ax2"):
                            with open(os.path.join(keep, f"{arm}-{page}-{step}.txt"), "w") as t:
                                t.write(texts[step])
                        h = lambda b: hashlib.sha256(b).hexdigest()
                        bare = lambda t: h(re.sub(r" \[ref=\d+\]", "", t).encode())
                        f.write(json.dumps(dict(kind="answer", arm=arm, page=page,
                                                ax1=h(texts["ax1"].encode()), ax2=h(texts["ax2"].encode()),
                                                ax1_bare=bare(texts["ax1"]), ax2_bare=bare(texts["ax2"]),
                                                ax1_bytes=len(texts["ax1"]), png=h(open(shot, "rb").read()),
                                                png_bytes=os.path.getsize(shot))) + "\n")
                    f.flush()
            print(f"round {k + 1}/{rounds} done", flush=True)


if __name__ == "__main__":
    if sys.argv[1] == "compare":
        compare(*sys.argv[2:4])
    elif sys.argv[1] == "run":
        main()
    else:
        sys.exit(__doc__)
