#!/usr/bin/env python3
"""Timeline of one step from NV_EXP_T logs: tline.py OUT.jsonl ARM PAGE STEP ROUND LOGDIR"""
import json, os, sys
out, arm, page, step, rnd, logdir = sys.argv[1:7]
row = next(r for r in map(json.loads, open(out)) if r.get("kind") == "step" and r["arm"] == arm
           and r["page"] == page and r["step"] == step and r["round"] == int(rnd))
t0, t1 = row["at"], row["at"] + row["wall"]
lines = []
for f in os.listdir(logdir):
    pid = f.split(".")[0]
    for l in open(os.path.join(logdir, f)):
        t, rest = l.split(" ", 1)
        t = float(t)
        if t0 <= t <= t1:
            lines.append((t, pid, rest.rstrip()))
print(f"{arm} {page} {step} round {rnd}: wall {row['wall']:.1f} ms")
prev = t0
for t, pid, rest in sorted(lines):
    print(f"{t - t0:7.2f} +{t - prev:6.2f} {pid:>6} {rest[:90]}")
    prev = t
