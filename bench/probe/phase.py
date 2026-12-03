#!/usr/bin/env python3
"""Per-position medians of a step's CDP round trips and session gaps, per arm, from NV_EXP_T logs.
phase.py OUT.jsonl PAGE STEP ARM=LOGDIR [ARM=LOGDIR ...]
Only the session's own lines (S sent, R read) count; positions are aligned by the
sequence of methods, and steps whose sequence differs from the arm's most common one are counted apart."""
import collections, json, os, statistics, sys
out, page, step = sys.argv[1:4]
arms = dict(a.split("=", 1) for a in sys.argv[4:])
rows = [r for r in map(json.loads, open(out)) if r.get("kind") == "step"]
def load(d):
    ev = []
    for f in os.listdir(d):
        pid = f.split(".")[0]
        for l in open(os.path.join(d, f)):
            t, rest = l.split(" ", 1)
            ev.append((float(t), pid, rest.split()))
    ev.sort()
    return ev
res = {}
for arm, d in arms.items():
    ev = load(d)
    seqs = []
    for r in rows:
        if (r["arm"], r["page"], r["step"]) != (arm, page, step):
            continue
        t0, t1 = r["at"], r["at"] + r["wall"]
        win = [e for e in ev if t0 <= e[0] <= t1 and e[2][0] in ("S", "R")]
        sent = {}
        items = []  # (label, ms)
        last = t0
        for t, pid, parts in win:
            if parts[0] == "S":
                items.append((f"gap>{parts[2]}", t - last))
                sent[parts[1]] = (t, parts[2])
            elif parts[0] == "R" and len(parts) > 1 and parts[1] in sent:
                s_t, m = sent.pop(parts[1])
                items.append((f"rt {m}", t - s_t))
                last = t
        items.append(("gap>end", t1 - last))
        seqs.append((r["wall"], items))
    common = collections.Counter(tuple(l for l, _ in it) for _, it in seqs).most_common(1)[0][0]
    same = [it for _, it in seqs if tuple(l for l, _ in it) == common]
    res[arm] = (common, same, len(seqs))
names = list(arms)
base = res[names[0]][0]
for a in names[1:]:
    if res[a][0] != base:
        print(f"note: {a}'s sequence differs from {names[0]}'s")
print(f"{page} {step}: steps with the common sequence: " + ", ".join(f"{a} {len(res[a][1])}/{res[a][2]}" for a in names))
for i, label in enumerate(base):
    cells = []
    for a in names:
        common, same, _ = res[a]
        if common == base and same:
            cells.append(f"{statistics.median(it[i][1] for it in same):7.2f}")
        else:
            cells.append("    -  ")
    print(f"{i:3d} {label[:44]:44s} " + " ".join(cells))
