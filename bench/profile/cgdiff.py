#!/usr/bin/env python3
"""Self cost (Ir) per function and per source line from callgrind.out files, summed with signs.

usage: cgdiff.py [--div N] [--top K] [--lines] +FILE -FILE ...
  +FILE adds a file's costs, -FILE subtracts them; the result is divided by N (reps).
  Prints the top K functions (and, with --lines, the top K source lines) of the signed sum.
Handles callgrind's name compression ("(id) name") and relative positions (+n, -n, *).
"""
import re
import sys
from collections import defaultdict


def parse(path):
    fns = defaultdict(int)
    lines = defaultdict(int)
    names = {"fl": {}, "fn": {}}
    fl = fi = fn = None
    last = 0
    skip_next = False
    rx = re.compile(r"^\((\d+)\)(?: (.*))?$")

    def name(kind, v):
        m = rx.match(v)
        if not m:
            return v
        i, s = m.group(1), m.group(2)
        table = names["fn" if kind == "fn" else "fl"]
        if s is not None:
            table[i] = s
        return table.get(i, "?")

    with open(path, errors="replace") as f:
        for raw in f:
            line = raw.rstrip("\n")
            if not line:
                continue
            c = line[0]
            if c.isdigit() or c in "+-*":
                parts = line.split()
                p = parts[0]
                if p == "*":
                    pos = last
                elif p[0] in "+-":
                    pos = last + int(p)
                else:
                    pos = int(p)
                last = pos
                if skip_next:
                    skip_next = False
                    continue
                cost = int(parts[1]) if len(parts) > 1 else 0
                fns[fn] += cost
                lines[(fi or fl, pos, fn)] += cost
                continue
            key, _, val = line.partition("=")
            if key == "fl":
                fl = name("fl", val); fi = None
            elif key in ("fi", "fe"):
                fi = name("fl", val)
            elif key == "fn":
                fn = name("fn", val); fi = None
            elif key in ("cfl", "cfi"):
                name("fl", val)
            elif key == "cfn":
                name("fn", val)
            elif key == "calls":
                skip_next = True
    return fns, lines


def main():
    args = sys.argv[1:]
    div, top, want_lines = 1, 25, False
    files = []
    while args:
        a = args.pop(0)
        if a == "--div":
            div = float(args.pop(0))
        elif a == "--top":
            top = int(args.pop(0))
        elif a == "--lines":
            want_lines = True
        else:
            files.append((1 if a[0] == "+" else -1, a[1:]))
    F = defaultdict(int)
    L = defaultdict(int)
    for sign, p in files:
        fns, lines = parse(p)
        for k, v in fns.items():
            F[k] += sign * v
        for k, v in lines.items():
            L[k] += sign * v
    total = sum(F.values())
    print(f"total self Ir (signed sum / {div:g}): {total / div:,.0f}")
    print("-- functions (self Ir per rep)")
    for k, v in sorted(F.items(), key=lambda kv: -abs(kv[1]))[:top]:
        print(f"{v / div:>14,.0f}  {k}")
    if want_lines:
        print("-- source lines (self Ir per rep)")
        for (fl, ln, fn), v in sorted(L.items(), key=lambda kv: -abs(kv[1]))[:top]:
            print(f"{v / div:>14,.0f}  {fl}:{ln}  [{fn}]")


if __name__ == "__main__":
    main()
