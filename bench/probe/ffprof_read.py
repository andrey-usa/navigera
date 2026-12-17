"""Split each recorded call window by what Firefox's main threads did in it.

Usage: ffprof_read.py <calls.jsonl> <profile.json>... > split.jsonl

For each call window of ffprof.py ([t0, t1], wall clock ms), from the
Gecko profiles written at shutdown (parent + content processes'
GeckoMain threads): busy ms (samples whose leaf category is not Idle,
by sample interval), CPU ms (threadCPUDelta), ms by category of the leaf
frame, the content process's top leaf frames, its JS functions by tier
(the sample's innermost JS frame: interpreter / baseline / ion) and the
markers that overlap the window (GC, CC, styles, reflow). Then the
medians by (arm, call) as ::notice lines.
"""
import collections, json, statistics, sys

calls_path, prof_paths = sys.argv[1], sys.argv[2:]
calls = [json.loads(l) for l in open(calls_path) if l.strip()]
windows = [c for c in calls if "arm" in c]
spans = [c for c in calls if c.get("mark") == "span"]


def threads_of(profile):
    """(process kind, pid, meta, thread) for every GeckoMain thread."""
    out = []

    def walk(p):
        meta = p["meta"]
        for t in p.get("threads", []):
            if t.get("name") == "GeckoMain":
                out.append((t.get("processType") or "default", t.get("pid"), meta, t))
        for sub in p.get("processes", []):
            walk(sub)

    walk(profile)
    return out


def at(row, i):
    """A row's field i; the profile leaves out a row's trailing nulls."""
    return row[i] if i is not None and i < len(row) else None


class Thread:
    def __init__(self, kind, pid, meta, t):
        self.kind, self.pid = kind, pid
        self.start = meta["startTime"]
        self.interval = meta.get("interval", 1.0)
        cats = meta.get("categories") or []
        self.cat_names = [c["name"] for c in cats]
        self.idle = self.cat_names.index("Idle") if "Idle" in self.cat_names else -1
        units = (meta.get("sampleUnits") or {}).get("threadCPUDelta")
        self.cpu_scale = {"µs": 0.001, "ns": 0.000001}.get(units)
        st = t["stringTable"]
        ft, fs = t["frameTable"]["data"], t["frameTable"]["schema"]
        kt, ks = t["stackTable"]["data"], t["stackTable"]["schema"]
        self.frame_name = [st[at(f, fs["location"])] for f in ft]
        self.frame_cat = [at(f, fs.get("category")) for f in ft]
        impl = fs.get("implementation")
        self.frame_impl = [(st[v] if isinstance(v, int) else v) for v in (at(f, impl) for f in ft)]
        self.stack_prefix = [at(s, ks["prefix"]) for s in kt]
        self.stack_frame = [at(s, ks["frame"]) for s in kt]
        ss = t["samples"]["schema"]
        self.samples = []  # (abs ms, stack, cpu delta)
        cpu_i = ss.get("threadCPUDelta")
        acc = 0.0
        for row in t["samples"]["data"]:
            stack = at(row, ss["stack"])
            if "time" in ss:
                tm = at(row, ss["time"])
            else:
                acc += at(row, ss["timeDeltas"]) or 0
                tm = acc
            cpu = at(row, cpu_i)
            self.samples.append((self.start + tm, stack, cpu))
        ms = t.get("markers") or {}
        mschema, self.markers = ms.get("schema") or {}, []
        for row in ms.get("data") or []:
            nm = at(row, mschema.get("name"))
            name = st[nm] if isinstance(nm, int) else str(nm)
            s0, s1 = at(row, mschema.get("startTime")), at(row, mschema.get("endTime"))
            if s0 is None:
                continue
            self.markers.append((name, self.start + s0, self.start + (s1 if s1 is not None else s0)))
        self.cache = {}

    def leaf_cat(self, stack):
        s = stack
        while s is not None:
            c = self.frame_cat[self.stack_frame[s]]
            if c is not None:
                return c
            s = self.stack_prefix[s]
        return None

    def js_frame(self, stack):
        """The innermost frame that looks like a JS function (has a tier)."""
        s = stack
        while s is not None:
            f = self.stack_frame[s]
            c = self.frame_cat[f]
            if self.frame_impl[f] or (c is not None and self.cat_names[c] == "JavaScript" and "(" in self.frame_name[f]):
                return f
            s = self.stack_prefix[s]
        return None

    def window(self, t0, t1, detail):
        busy = cpu = 0.0
        cats = collections.Counter()
        leaves = collections.Counter()
        js = collections.Counter()
        tiers = collections.Counter()
        n = 0
        for tm, stack, d in self.samples:
            if tm < t0 or tm > t1 or stack is None:
                continue
            n += 1
            c = self.leaf_cat(stack)
            if d is not None and self.cpu_scale:
                cpu += d * self.cpu_scale
            if c == self.idle:
                continue
            busy += self.interval
            cats[self.cat_names[c] if c is not None else "?"] += self.interval
            if detail:
                leaves[self.frame_name[self.stack_frame[stack]][:90]] += self.interval
                f = self.js_frame(stack)
                if f is not None:
                    js[self.frame_name[f][:90]] += self.interval
                    tiers[self.frame_impl[f] or "interpreter"] += self.interval
        marks = collections.Counter()
        if detail:
            for name, m0, m1 in self.markers:
                if m1 >= t0 and m0 <= t1:
                    marks[name] += min(m1, t1) - max(m0, t0)
        return {"samples": n, "busy": round(busy, 2), "cpu": round(cpu, 2) if self.cpu_scale else None,
                "cats": {k: round(v, 2) for k, v in cats.most_common()},
                "leaves": {k: round(v, 2) for k, v in leaves.most_common(12)},
                "js": {k: round(v, 2) for k, v in js.most_common(10)},
                "tiers": {k: round(v, 2) for k, v in tiers.most_common()},
                "markers": {k: round(v, 2) for k, v in marks.most_common(12)}}


threads = []
for p in prof_paths:
    try:
        prof = json.load(open(p))
    except (OSError, ValueError) as e:
        print(f"::warning title=ffprof_read::{p}: {e}", file=sys.stderr)
        continue
    for kind, pid, meta, t in threads_of(prof):
        threads.append((p, Thread(kind, pid, meta, t)))
    print(f"::notice title=ffprof_read {p}::GeckoMain threads: " +
          ", ".join(f"{th.kind}:{th.pid} {len(th.samples)} samples, interval {th.interval}" for q, th in threads if q == p),
          file=sys.stderr)

# Each session's own Firefox: the profile whose parent thread's samples
# hold the most of that session's call windows.
def session_threads(span):
    mine = [w for w in windows if w["tag"] == span["tag"] and w["session"] == span["session"]]
    best, best_n = None, 0
    for p, th in threads:
        if th.kind != "default" or not th.samples:
            continue
        a, b = th.samples[0][0], th.samples[-1][0]
        n = sum(1 for w in mine if a <= w["t0"] and w["t1"] <= b)
        if n > best_n:
            best, best_n = p, n
    if best is not None and best_n < len(mine):
        print(f"::warning title=ffprof_read::{span['session']} of {span['tag']}: profile holds {best_n} of {len(mine)} windows", file=sys.stderr)
    return [x for q, x in threads if q == best] if best else []


out = []
for span in spans:
    ths = session_threads(span)
    if not ths:
        print(f"::warning title=ffprof_read::no profile covers session {span['session']} of {span['tag']}", file=sys.stderr)
        continue
    parent = [t for t in ths if t.kind == "default"]
    content = [t for t in ths if t.kind == "tab"]
    for w in windows:
        if w["tag"] != span["tag"] or w["session"] != span["session"]:
            continue
        # The content process that did the most in this window is the page's.
        cw = sorted(((t.window(w["t0"], w["t1"], False)["busy"], i) for i, t in enumerate(content)), reverse=True)
        page_t = content[cw[0][1]] if cw else None
        row = dict(w)
        row["content"] = page_t.window(w["t0"], w["t1"], True) if page_t else None
        row["parent"] = parent[0].window(w["t0"], w["t1"], True) if parent else None
        row["content_pid"] = page_t.pid if page_t else None
        out.append(row)
        print(json.dumps(row))

cells = collections.defaultdict(list)
for r in out:
    cells[(r["tag"], r["arm"], r["call"])].append(r)
for (tag, arm, call), rs in sorted(cells.items()):
    def med(f):
        xs = [f(r) for r in rs]
        xs = [x for x in xs if x is not None]
        return statistics.median(xs) if xs else float("nan")
    cat_keys = sorted({k for r in rs for k in (r["content"] or {}).get("cats", {})})
    cats = " ".join(f"{k} {med(lambda r, k=k: (r['content'] or {}).get('cats', {}).get(k, 0.0)):.2f}" for k in cat_keys)
    tier_keys = sorted({k for r in rs for k in (r["content"] or {}).get("tiers", {})})
    tiers = " ".join(f"{k} {med(lambda r, k=k: (r['content'] or {}).get('tiers', {}).get(k, 0.0)):.2f}" for k in tier_keys)
    print(f"::notice title=ffprof {tag} {arm} #{call} n={len(rs)}::wall {med(lambda r: r['wall']):.2f}; "
          f"content busy {med(lambda r: (r['content'] or {}).get('busy')):.2f} cpu {med(lambda r: (r['content'] or {}).get('cpu')):.2f} "
          f"[{cats}] tiers [{tiers}]; parent busy {med(lambda r: (r['parent'] or {}).get('busy')):.2f} "
          f"cpu {med(lambda r: (r['parent'] or {}).get('cpu')):.2f}", file=sys.stderr)
