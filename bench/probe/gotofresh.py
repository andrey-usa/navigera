"""A Firefox goto in a freshly launched browser, as the bench times it.

The bench's goto is the first op of each round's session: the browser is
launched, page_a is loaded (untimed) and rests 0.3 s, then the timed
gotos come. Here every arm gets a fresh browser per round (one browser
alive at a time, arms rotated per round, reversed on odd rounds) and
GOTOS timed gotos, each followed by an untimed title read and a rest of
up to one frame, with the Firefox process tree's CPU over each goto.

Arms: nv (as released), nv-<prefs> (navigera's profile plus a group of
the preferences Puppeteer's profile has: all, all but fission, fission
alone, remote settings alone, each half of the rest by name), raw-nv /
raw-pp (a raw BiDi client on Firefox launched as navigera / Puppeteer
launch it, navigate wait=complete), pp (Puppeteer's page.goto).

Usage:
  gotofresh.py <navigera> <firefox> <base url> <rounds> <out.jsonl> <pp profile dir>
  gotofresh.py --summarize <out.jsonl>
"""
import json, os, random, re, shutil, sys, tempfile, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import gotosplit as g  # noqa: E402

GOTOS = int(os.environ.get("GOTOFRESH_GOTOS", "15"))
TICK = os.sysconf("SC_CLK_TCK")


def tree_cpu_ms(roots):
    """CPU (user + system, ms) of the processes in `roots` and every descendant."""
    kids, cpu = {}, {}
    for d in os.listdir("/proc"):
        if not d.isdigit():
            continue
        try:
            stat = open(f"/proc/{d}/stat").read()
        except OSError:
            continue
        rest = stat.rsplit(")", 1)[1].split()
        kids.setdefault(int(rest[1]), []).append(int(d))
        cpu[int(d)] = (int(rest[11]) + int(rest[12])) * 1000.0 / TICK
    total, todo, seen = 0.0, list(roots), set()
    while todo:
        p = todo.pop()
        if p in seen:
            continue
        seen.add(p)
        total += cpu.get(p, 0.0)
        todo += kids.get(p, [])
    return total


def procs():
    """pid -> (ppid, comm, start time, cmdline parts)."""
    out = {}
    for d in os.listdir("/proc"):
        if not d.isdigit():
            continue
        try:
            stat = open(f"/proc/{d}/stat").read()
            cmd = open(f"/proc/{d}/cmdline", "rb").read().split(b"\0")
        except OSError:
            continue
        head, rest = stat.rsplit(")", 1)
        rest = rest.split()
        out[int(d)] = (int(rest[1]), head.split("(", 1)[1], int(rest[19]), cmd)
    return out


def firefox_of_nv():
    """The newest Firefox navigera launched (one session is alive at a time)."""
    found = [(st, pid) for pid, (_, _, st, cmd) in procs().items()
             if any(b"navigera-firefox-" in c for c in cmd) and any(c.startswith(b"--remote-debugging-port") for c in cmd)]
    return max(found)[1] if found else None


def firefox_children(pid):
    return [p for p, (pp, comm, _, _) in procs().items() if pp == pid and "firefox" in comm] or [pid]


def summarize(path):
    rows = [json.loads(l) for l in open(path) if l.strip()]
    calls = [r for r in rows if r.get("kind") == "goto"]
    arms = list(dict.fromkeys(r["arm"] for r in calls))
    by = {a: {(r["round"], r["i"]): r for r in calls if r["arm"] == a} for a in arms}

    def paired(a, b, sel):
        d = [by[a][k]["ms"] - by[b][k]["ms"] for k in by[a] if k in by[b] and sel(k[1])]
        if not d:
            return "n/a"
        rnd = random.Random(7)
        boots = sorted(g.med([rnd.choice(d) for _ in d]) for _ in range(2000))
        return f"{g.med(d):+.2f} [{boots[50]:+.2f}, {boots[1949]:+.2f}]"

    first5 = lambda i: i < 5  # noqa: E731  the bench's 5 reps per round
    later = lambda i: i >= 10  # noqa: E731
    lines = ["| arm | reps 1-5 median | min | p10 | p90 | reps 11-15 median | goto CPU ms (1-5) | idle CPU ms/s before | reps 1-5 vs nv | vs pp |",
             "|---|---|---|---|---|---|---|---|---|---|"]
    notes = []
    for a in arms:
        f = [r["ms"] for k, r in by[a].items() if first5(k[1])]
        l = [r["ms"] for k, r in by[a].items() if later(k[1])]
        cpu = [r["cpu"] for k, r in by[a].items() if first5(k[1]) and r.get("cpu") is not None]
        idle = [r["idle_cpu_per_s"] for r in rows if r.get("kind") == "session" and r["arm"] == a and r.get("idle_cpu_per_s") is not None]
        lines.append(f"| {a} | {g.med(f):.2f} | {min(f):.2f} | {g.q(f, .1):.2f} | {g.q(f, .9):.2f} | {g.med(l):.2f} | "
                     f"{g.med(cpu):.1f} | {g.med(idle):.0f} | {'base' if a == 'nv' else paired(a, 'nv', first5)} | "
                     f"{'base' if a == 'pp' else paired(a, 'pp', first5)} |")
        notes.append(f"{a} {g.med(f):.1f}/{g.med(l):.1f}")
    lines += ["", "| arm | " + " | ".join(f"#{i + 1}" for i in range(GOTOS)) + " |", "|---|" + "---|" * GOTOS]
    for a in arms:
        lines.append(f"| {a} | " + " | ".join(f"{g.med([r['ms'] for k, r in by[a].items() if k[1] == i]):.1f}" for i in range(GOTOS)) + " |")
    table = "\n".join(lines)
    print(table)
    print("::notice title=fresh goto medians, reps 1-5 / 11-15 (ms)::" + "; ".join(notes))
    for a in arms:
        if a not in ("nv", "pp"):
            print(f"::notice title=fresh {a}::reps 1-5 vs nv {paired(a, 'nv', first5)}; vs pp {paired(a, 'pp', first5)}")
    if "pp" in by:
        print(f"::notice title=fresh nv vs pp::reps 1-5 {paired('nv', 'pp', first5)}; reps 11-15 {paired('nv', 'pp', later)}")
    s = os.environ.get("GITHUB_STEP_SUMMARY")
    if s:
        with open(s, "a") as fh:
            fh.write("## Firefox goto in a fresh browser\n\n" + table + "\n")


def prefs_of(userjs):
    out = {}
    for line in open(userjs):
        m = re.match(r'\s*user_pref\("([^"]+)",\s*(.*)\);\s*$', line)
        if m:
            out[m.group(1)] = m.group(2)
    return out


def main():
    exe, firefox, base, rounds, out_path, pp_profile = sys.argv[1:7]
    rounds = int(rounds)
    url = f"{base}/page_a.html"
    tmp = tempfile.mkdtemp(prefix="gotofresh-")
    pp_prefs = prefs_of(os.path.join(pp_profile, "user.js"))
    fis = "fission.webContentIsolationStrategy"
    rs = "services.settings.server"
    rest = sorted(k for k in pp_prefs if k not in (fis, rs))
    groups = {
        "nv-pp": list(pp_prefs),
        "nv-ppnofis": [k for k in pp_prefs if k != fis],
        "nv-fis0": [fis],
        "nv-rs": [rs],
        "nv-ppA": rest[:len(rest) // 2],
        "nv-ppB": rest[len(rest) // 2:],
    }
    files = {}
    for name, keys in groups.items():
        files[name] = os.path.join(tmp, f"{name}.js")
        with open(files[name], "w") as f:
            f.write("".join(f'user_pref("{k}", {pp_prefs[k]});\n' for k in keys))
    out = open(out_path, "w")

    def emit(**row):
        out.write(json.dumps(row) + "\n")
        out.flush()

    emit(kind="info", groups=groups)
    arms = ["nv", *groups, "raw-nv", "raw-pp", "pp"]
    if os.environ.get("GOTOFRESH_ARMS"):
        arms = [a for a in arms if a in os.environ["GOTOFRESH_ARMS"].split(",")]
    rng = random.Random(13)
    for rnd in range(rounds):
        order = arms[rnd % len(arms):] + arms[:rnd % len(arms)]
        if rnd % 2:
            order.reverse()
        for arm in order:
            t_launch = time.perf_counter()
            if arm.startswith("nv"):
                extra = {"NV_EXP_EXTRA_PREFS": files[arm]} if arm in files else {}
                s = g.Nv(exe, firefox, tmp, f"{arm}-{rnd}", extra)
                roots = [firefox_of_nv()]
                goto = lambda: s.goto_cli(url)[0]  # noqa: E731
                title = s.title
            elif arm.startswith("raw-"):
                which = arm.split("-")[1]
                prof = os.path.join(tmp, f"{arm}-{rnd}")
                if which == "nv":
                    os.makedirs(prof)
                    open(os.path.join(prof, "user.js"), "w").write(g.nv_prefs())
                    env = dict(os.environ, MOZ_CRASHREPORTER_DISABLE="1")
                    args = ["--remote-debugging-port=0", "--profile", prof, "--no-remote", "--new-instance", "--headless", "about:blank"]
                else:
                    shutil.copytree(pp_profile, prof)
                    env = dict(os.environ)
                    args = ["--headless", "about:blank", "--remote-debugging-port=0", "--profile", prof]
                s = g.Raw(firefox, args, prof, env)
                roots = [s.p.pid]
                goto = lambda: s.goto(url, "C")  # noqa: E731
                title = s.title
            else:
                s = g.Pp(firefox)
                # Firefox's processes, not node's.
                roots = firefox_children(s.p.pid)
                goto = lambda: s.call(op="goto", url=url)[0]  # noqa: E731
                title = lambda: s.call(op="eval", expr="document.title")[1]  # noqa: E731
            ready = time.perf_counter()
            # The setup goto and its rest (ops_agent's goto_setup).
            goto()
            title()
            c0, t0 = tree_cpu_ms(roots), time.perf_counter()
            time.sleep(0.3)
            idle = (tree_cpu_ms(roots) - c0) / (time.perf_counter() - t0)
            emit(kind="session", arm=arm, round=rnd, launch_ms=round((ready - t_launch) * 1000, 1),
                 idle_cpu_per_s=round(idle, 1))
            try:
                for i in range(GOTOS):
                    time.sleep(rng.random() * g.FRAME)
                    c = tree_cpu_ms(roots)
                    since = time.perf_counter() - ready
                    ms = goto()
                    cpu = tree_cpu_ms(roots) - c
                    t = title()
                    emit(kind="goto", arm=arm, round=rnd, i=i, ms=round(ms, 3), cpu=round(cpu, 1),
                         since_ready_s=round(since, 3), ok=str(t).startswith("Parts listing"))
            finally:
                s.close()
                time.sleep(0.5)


if __name__ == "__main__":
    if sys.argv[1] == "--summarize":
        summarize(sys.argv[2])
    else:
        main()
