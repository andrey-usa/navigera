"""Walk variants A/B'd in one Firefox session (experiment-70, step 2).

One navigera Firefox session (the bench's warm-up first) runs rounds; a
round runs every arm once, in an order rotated by the round, and an arm
is: goto page_a, rest 0.15 s, call #1, rest 0.15 s, call #2 (the bench's
snapshot-first and snapshot-again).

  ax-A..ax-E  `ax` with the walk read from NV_EXP_SNAPSHOT_FILE, which
              the arm writes first: A is the walk, B..E the candidates
              (bench/probe/walk/variants.py), so the answer and the Rust
              side are the same and only the page's walk differs
  ev-<name>   the walk by `eval`, kept per document as `ax` keeps it,
              answering its length: A, E and the one-part diagnostics

First, the same-answer check: on each check page, every candidate's
JSON and `ax` text against A's on the same document.

Usage:
  walkab.py <navigera> <base url> <firefox> <rounds> <out.jsonl> <check page>...
  walkab.py --summarize <out.jsonl>   (::notice lines + a markdown table)
"""
import json, os, random, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "walk"))
REST = 0.15


def summarize(path):
    rows = [json.loads(l) for l in open(path) if l.strip()]
    checks = [r for r in rows if r.get("kind") == "check"]
    bad = [r for r in checks if not r["same"]]
    print(f"::notice title=same answer::{len(checks) - len(bad)}/{len(checks)} candidate answers equal to the walk's"
          + (f"; DIFFERENT: {', '.join(r['page'] + ' ' + r['arm'] + ' ' + r['how'] for r in bad)}" if bad else ""))
    calls = [r for r in rows if r.get("kind") == "call"]
    by = {}
    for r in calls:
        by.setdefault((r["arm"], r["call"]), {})[r["round"]] = r["ms"]

    def med(xs):
        xs = sorted(xs)
        n = len(xs)
        return (xs[n // 2] + xs[(n - 1) // 2]) / 2 if n else float("nan")

    def paired(arm, base, call):
        a, b = by.get((arm, call), {}), by.get((base, call), {})
        d = [a[k] - b[k] for k in a if k in b]
        if not d:
            return float("nan"), float("nan"), float("nan"), 0
        rnd = random.Random(7)
        boots = sorted(med([rnd.choice(d) for _ in d]) for _ in range(2000))
        return med(d), boots[50], boots[1949], len(d)

    arms = sorted({r["arm"] for r in calls})
    lines = ["| arm | #1 median ms | #2 median ms | #1 vs base, paired median [95%] | #2 vs base |", "|---|---|---|---|---|"]
    notices = {"ax": [], "ev": []}
    for arm in arms:
        fam = arm.split("-")[0]
        base = f"{fam}-A"
        m1, m2 = med(by[(arm, 1)].values()), med(by[(arm, 2)].values())
        if arm == base:
            lines.append(f"| {arm} | {m1:.2f} | {m2:.2f} | base | base |")
            notices[fam].append(f"{arm}: #1 {m1:.2f}, #2 {m2:.2f} ms (n={len(by[(arm, 1)])})")
            continue
        d1, d2 = paired(arm, base, 1), paired(arm, base, 2)
        lines.append(f"| {arm} | {m1:.2f} | {m2:.2f} | {d1[0]:+.2f} [{d1[1]:+.2f}, {d1[2]:+.2f}] | {d2[0]:+.2f} [{d2[1]:+.2f}, {d2[2]:+.2f}] |")
        notices[fam].append(f"{arm}: #1 {m1:.2f} ({d1[0]:+.2f} [{d1[1]:+.2f}, {d1[2]:+.2f}]), #2 {m2:.2f} ({d2[0]:+.2f} [{d2[1]:+.2f}, {d2[2]:+.2f}]) ms vs {base}, n={d1[3]}")
    for fam, ns in notices.items():
        if ns:
            print(f"::notice title=walk A/B {fam}::" + " | ".join(ns))
    inside = [r for r in calls if "in_call" in r]
    if inside:
        lines += ["", "| arm, call | wall | page call (walk + transfer) | parse | print | rest (CLI, socket, before) |", "|---|---|---|---|---|---|"]
        for arm in sorted({r["arm"] for r in inside}):
            for c in (1, 2):
                rs = [r for r in inside if r["arm"] == arm and r["call"] == c]
                w, pc, pa, pr = (med([r[k] for r in rs]) for k in ("ms", "in_call", "in_parse", "in_print"))
                rest = med([r["ms"] - r["in_call"] - r["in_parse"] - r["in_print"] for r in rs])
                lines.append(f"| {arm} #{c} | {w:.2f} | {pc:.2f} | {pa:.2f} | {pr:.2f} | {rest:.2f} |")
                notices["ax"].append(f"{arm} #{c} inside: page call {pc:.2f}, parse {pa:.2f}, print {pr:.2f}, rest {rest:.2f}")
    table = "\n".join(lines)
    print(table)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a") as f:
            f.write("## Walk variants, paired in one Firefox session\n\n" + table + "\n")
    return 1 if bad else 0


if sys.argv[1] == "--summarize":
    sys.exit(summarize(sys.argv[2]))

import variants  # noqa: E402

exe, base, firefox, rounds, out_path = sys.argv[1:6]
check_pages = sys.argv[6:]
rounds = int(rounds)
page = f"{base}/page_a.html"
walk_file = os.path.join(os.environ.get("RUNNER_TEMP", "/tmp"), "walk-current.js")
env = {k: v for k, v in os.environ.items() if k != "NAVIGERA_OUTPUT"}
env["NAVIGERA_SHARED_BROWSER"] = "0"
env["NV_EXP_SNAPSHOT_FILE"] = walk_file
# Where each `ax` spent its time inside navigera (a line per read).
times_file = os.path.join(os.environ.get("RUNNER_TEMP", "/tmp"), "walk-times.jsonl")
env["NV_EXP_AX_TIMES"] = times_file
out = open(out_path, "w")


def emit(**row):
    out.write(json.dumps(row) + "\n")
    out.flush()


def kept_eval(name, src, answer):
    # As `kept` in src/wd/mod.rs: the function made once per document.
    return (f"() => {{ const k = Symbol.for('navigera.exp.{name}'); let f = window[k]; "
            f"if (typeof f !== 'function') {{ f = ({src}); Object.defineProperty(window, k, {{ value: f }}); }} "
            f"return {answer}; }}")


EV = {"A": variants.CANDIDATES["A"], "E": variants.CANDIDATES["E"], **variants.DIAGNOSTICS}
EV_SRC = {k: kept_eval(k, v, "JSON.stringify(f(400000)).length") for k, v in EV.items()}
session = f"walkab-{time.monotonic_ns()}"


def run(*a):
    t0 = time.perf_counter()
    r = subprocess.run([exe, "--session", session, *a], capture_output=True, text=True, env=env)
    ms = (time.perf_counter() - t0) * 1000.0
    if r.returncode != 0:
        raise SystemExit(f"{a[0]} failed: {r.stdout[-600:]} {r.stderr[-600:]}")
    return ms, r.stdout


def use_walk(name):
    with open(walk_file, "w") as f:
        f.write(variants.CANDIDATES[name] + "\n")


use_walk("A")
# WALKAB_START (a JSON list) starts another engine, for a local try.
run("start", *(json.loads(os.environ["WALKAB_START"]) if os.environ.get("WALKAB_START") else ["--engine", "firefox", "--executable", firefox]))
try:
    # Same answer: JSON by eval and ax text, each candidate against A on
    # one document.
    for p in check_pages:
        run("goto", f"{base}/{p}")
        time.sleep(0.3)
        ref_json = ref_ax = None
        for name in variants.CANDIDATES:
            _, j = run("eval", kept_eval("chk" + name, variants.CANDIDATES[name], "JSON.stringify(f(400000))"))
            use_walk(name)
            _, ax = run("--raw", "ax")
            if name == "A":
                ref_json, ref_ax = j, ax
                continue
            emit(kind="check", page=p, arm=name, how="json", same=j == ref_json, len=len(j), ref=len(ref_json))
            emit(kind="check", page=p, arm=name, how="ax", same=ax == ref_ax, len=len(ax), ref=len(ref_ax))
    # The bench's ops before its snapshot cells, on page_a.
    use_walk("A")
    run("goto", page)
    run("eval", "(() => document.querySelector('h1').textContent)()")
    run("fill", "--selector", "#q", "--value", "lamp")
    run("click", "--selector", "#search")
    for _ in range(3):
        run("ax")
    arms = [f"ax-{k}" for k in variants.CANDIDATES] + [f"ev-{k}" for k in EV]
    if os.environ.get("WALKAB_ARMS"):
        arms = [a for a in arms if a in os.environ["WALKAB_ARMS"].split(",")]
    for rnd in range(rounds):
        order = arms[rnd % len(arms):] + arms[:rnd % len(arms)]
        if rnd % 2:
            order.reverse()
        for arm in order:
            fam, name = arm.split("-", 1)
            if fam == "ax":
                use_walk(name)
            run("goto", page)
            for call in (1, 2):
                time.sleep(REST)
                inside = {}
                if fam == "ax":
                    ms, o = run("ax")
                    try:
                        inside = {"in_" + k: v for k, v in json.loads(open(times_file).read().splitlines()[-1]).items()}
                    except (OSError, IndexError, ValueError):
                        pass
                else:
                    ms, o = run("eval", EV_SRC[name])
                emit(kind="call", arm=arm, round=rnd, call=call, ms=round(ms, 3), out=len(o), **inside)
finally:
    subprocess.run([exe, "--session", session, "stop"], capture_output=True, env=env)
