"""Where a Firefox goto's time goes: navigera against raw BiDi and Puppeteer.

Every arm is alive at once (its own Firefox), and each round runs every
arm in an order rotated by the round (reversed on odd rounds); an arm's
turn is GOTOS gotos of page_a in a row, each followed by an untimed title
read and a rest of up to one frame, as the bench's goto reps are.

  nv-cli      navigera `goto`, a process per call (the bench's way)
  nv-sock     the same session's goto sent on its socket, no process
  nv-nopre    no preload script (listeners not recorded)
  nv-nosub    no event subscriptions
  nv-nostate  goto answers after the navigate, without the state read
  nv-bare     the three above together
  nv-fis0     navigera's profile + fission.webContentIsolationStrategy 0
  nv-pprefs   navigera's profile + Puppeteer's profile preferences
  raw-nv-C    raw BiDi client, Firefox launched as navigera launches it,
              browsingContext.navigate wait=complete
  raw-nv-I    the same Firefox, navigate wait=interactive then the load
              event (Puppeteer's goto)
  raw-pp-C/I  the same two on a Firefox launched as Puppeteer launches it
  pp          Puppeteer's own page.goto (the bench's firefox_library.mjs)

Usage:
  gotosplit.py <navigera> <firefox> <base url> <rounds> <out.jsonl> <pp profile dir>
  gotosplit.py --summarize <out.jsonl>
"""
import json, os, random, re, shutil, socket, subprocess, sys, tempfile, threading, time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
GOTOS = 3
FRAME = 1 / 60
TITLE_EXPR = "(() => document.title)()"


def med(xs):
    xs = sorted(xs)
    n = len(xs)
    return (xs[n // 2] + xs[(n - 1) // 2]) / 2 if n else float("nan")


def q(xs, p):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(round(p * (len(xs) - 1))))] if xs else float("nan")


def summarize(path):
    rows = [json.loads(l) for l in open(path) if l.strip()]
    calls = [r for r in rows if r.get("kind") == "goto"]
    by = {}
    for r in calls:
        by.setdefault(r["arm"], {})[(r["round"], r["i"])] = r
    arms = list(dict.fromkeys(r["arm"] for r in calls))

    def paired(a, b):
        d = [by[a][k]["ms"] - by[b][k]["ms"] for k in by[a] if k in by.get(b, {})]
        if not d:
            return "n/a"
        rnd = random.Random(7)
        boots = sorted(med([rnd.choice(d) for _ in d]) for _ in range(2000))
        return f"{med(d):+.2f} [{boots[50]:+.2f}, {boots[1949]:+.2f}]"

    lines = ["| arm | n | median | min | p10 | p25 | p75 | p90 | max | vs nv-cli | vs pp |",
             "|---|---|---|---|---|---|---|---|---|---|---|"]
    notes = []
    for a in arms:
        ms = [r["ms"] for r in by[a].values()]
        lines.append(f"| {a} | {len(ms)} | {med(ms):.2f} | {min(ms):.2f} | {q(ms, .1):.2f} | {q(ms, .25):.2f} | "
                     f"{q(ms, .75):.2f} | {q(ms, .9):.2f} | {max(ms):.2f} | "
                     f"{'base' if a == 'nv-cli' else paired(a, 'nv-cli')} | {'base' if a == 'pp' else paired(a, 'pp')} |")
        notes.append(f"{a} {med(ms):.1f} (p10 {q(ms, .1):.1f})")
    # Inside navigera: medians of each part.
    parts = ["spawn", "main_to_entered", "connect", "server_rt", "print", "exit",
             "srv_before_dispatch", "geo", "nav_send_to_answer", "state", "srv_after",
             "srv_done", "ev_navigationStarted", "ev_navigationCommitted", "ev_domContentLoaded",
             "ev_load", "answer_after_load", "browser_start_to_load"]
    lines += ["", "| arm | " + " | ".join(parts) + " |", "|---|" + "---|" * len(parts)]
    for a in arms:
        rs = [r for r in by[a].values() if "srv_done" in r or "spawn" in r]
        if not rs:
            continue
        cells = []
        for p in parts:
            xs = [r[p] for r in rs if p in r and r[p] is not None]
            cells.append(f"{med(xs):.2f}" if xs else "")
        lines.append(f"| {a} | " + " | ".join(cells) + " |")
    # First goto of a turn against the later ones.
    lines += ["", "| arm | first of turn median | later median |", "|---|---|---|"]
    for a in arms:
        f = [r["ms"] for r in by[a].values() if r["i"] == 0]
        l = [r["ms"] for r in by[a].values() if r["i"] > 0]
        lines.append(f"| {a} | {med(f):.2f} | {med(l):.2f} |")
    table = "\n".join(lines)
    print(table)
    print("::notice title=goto split medians (ms)::" + "; ".join(notes))
    for a in arms:
        if a != "pp" and "pp" in by:
            print(f"::notice title=goto {a} vs pp::{paired(a, 'pp')} ms; vs nv-cli {paired(a, 'nv-cli') if a != 'nv-cli' else 'base'}")
    s = os.environ.get("GITHUB_STEP_SUMMARY")
    if s:
        with open(s, "a") as f:
            f.write("## Firefox goto split\n\n" + table + "\n")


def drain(stream, found, key):
    for raw in iter(stream.readline, b""):
        line = raw.decode("utf-8", "replace")
        if key in line and "ws" not in found:
            found["ws"] = line.split(key, 1)[1].strip()
            found["ev"].set()
    found["ev"].set()


class Raw:
    """A raw BiDi client on a Firefox of its own."""

    def __init__(self, firefox, args, profile, env):
        from websockets.sync.client import connect
        self.p = subprocess.Popen([firefox, *args], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                  stderr=subprocess.PIPE, env=env, start_new_session=True)
        found = {"ev": threading.Event()}
        threading.Thread(target=drain, args=(self.p.stderr, found, "WebDriver BiDi listening on "), daemon=True).start()
        found["ev"].wait(60)
        if "ws" not in found:
            raise SystemExit(f"raw Firefox did not start: {args}")
        self.ws = connect(found["ws"].rstrip("/") + "/session", max_size=None, compression=None)
        self.id = 0
        self.loads = set()
        self.send("session.new", {"capabilities": {"alwaysMatch": {"unhandledPromptBehavior": {"default": "ignore"}}}})
        self.send("session.subscribe", {"events": ["browsingContext.load"]})
        self.ctx = self.send("browsingContext.getTree", {"maxDepth": 0})["contexts"][0]["context"]

    def write(self, method, params):
        self.id += 1
        self.ws.send(json.dumps({"id": self.id, "method": method, "params": params}))
        return self.id

    def read(self):
        v = json.loads(self.ws.recv())
        if v.get("type") == "event" and v.get("method") == "browsingContext.load":
            self.loads.add(v["params"].get("navigation"))
        return v

    def send(self, method, params):
        i = self.write(method, params)
        while True:
            v = self.read()
            if v.get("id") == i:
                if v.get("type") == "error":
                    raise RuntimeError(f"{method}: {v}")
                return v["result"]

    def goto(self, url, mode):
        self.loads.clear()
        t0 = time.perf_counter()
        r = self.send("browsingContext.navigate",
                      {"context": self.ctx, "url": url, "wait": "complete" if mode == "C" else "interactive"})
        if mode == "I":
            nav = r.get("navigation")
            while nav not in self.loads:
                self.read()
        return (time.perf_counter() - t0) * 1000.0

    def title(self):
        r = self.send("script.evaluate", {"expression": "document.title", "awaitPromise": False,
                                          "target": {"context": self.ctx}})
        return r["result"]["value"]

    def close(self):
        try:
            os.killpg(self.p.pid, 9)
        except ProcessLookupError:
            pass


class Nv:
    def __init__(self, exe, firefox, tmp, name, extra_env):
        self.exe, self.sock = exe, os.path.join(tmp, f"{name}.sock")
        self.times = os.path.join(tmp, f"{name}-srv.jsonl")
        self.cli_times = os.path.join(tmp, f"{name}-cli.jsonl")
        self.env = {k: v for k, v in os.environ.items() if k != "NAVIGERA_OUTPUT"}
        self.env.update({"NAVIGERA_SHARED_BROWSER": "0", "NV_EXP_TIMES": self.times, "NV_EXP_CLI_TIMES": self.cli_times})
        self.env.update(extra_env)
        self.run("start", "--engine", "firefox", "--executable", firefox)
        self.req = None

    def run(self, *a):
        pre = time.time() * 1000.0
        t0 = time.perf_counter()
        r = subprocess.run([self.exe, "--session", self.sock, *a], capture_output=True, text=True, env=self.env)
        ms = (time.perf_counter() - t0) * 1000.0
        if r.returncode != 0:
            raise SystemExit(f"{a[0]} failed: {r.stdout[-600:]} {r.stderr[-600:]}")
        return ms, r.stdout, pre

    @staticmethod
    def last(path):
        try:
            return json.loads(open(path).read().splitlines()[-1])
        except (OSError, IndexError, ValueError):
            return {}

    def inside(self, row, ms, pre=None):
        s = self.last(self.times)
        if s.get("op") == "goto":
            row["srv_done"] = s.get("done")
            row["srv_before_dispatch"] = s.get("dispatch")
            if "geo_done" in s and "dispatch" in s:
                row["geo"] = s["geo_done"] - s["dispatch"]
            if "nav_done" in s and "geo_done" in s:
                row["nav_send_to_answer"] = s["nav_done"] - s["geo_done"]
            if "state_done" in s:
                row["state"] = s["state_done"] - s["nav_done"]
            end = s.get("state_done", s.get("nav_done"))
            if end is not None:
                row["srv_after"] = s["done"] - end
            for ev in ("navigationStarted", "navigationCommitted", "domContentLoaded", "load"):
                if ev in s and "geo_done" in s:
                    row[f"ev_{ev}"] = s[ev] - s["geo_done"]
            if "load" in s and "nav_done" in s:
                row["answer_after_load"] = s["nav_done"] - s["load"]
            if "load_ts" in s and "navigationStarted_ts" in s:
                row["browser_start_to_load"] = s["load_ts"] - s["navigationStarted_ts"]
        if pre is not None:
            c = self.last(self.cli_times)
            if c:
                row["spawn"] = c["start_epoch"] - pre
                row["main_to_entered"] = c["entered"]
                row["connect"] = c["connected"] - c["entered"]
                row["server_rt"] = c["answered"] - c["connected"]
                row["print"] = c["printed"] - c["answered"]
                row["exit"] = ms - row["spawn"] - c["printed"]
                self.req = c["req"]
        return row

    def goto_cli(self, url):
        ms, _, pre = self.run("goto", url)
        return ms, pre

    def goto_sock(self, url):
        req = json.loads(self.req)
        req["url"] = url
        line = (json.dumps(req) + "\n").encode()
        t0 = time.perf_counter()
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        s.connect(self.sock)
        s.sendall(line)
        s.shutdown(socket.SHUT_WR)
        buf = b""
        while not buf.endswith(b"\n"):
            chunk = s.recv(65536)
            if not chunk:
                break
            buf += chunk
        s.close()
        ms = (time.perf_counter() - t0) * 1000.0
        if not json.loads(buf).get("ok"):
            raise SystemExit(f"socket goto failed: {buf[:500]}")
        return ms

    def title(self):
        _, out, _ = self.run("eval", TITLE_EXPR)
        return out.strip()

    def close(self):
        subprocess.run([self.exe, "--session", self.sock, "quit"], capture_output=True, env=self.env)


class Pp:
    def __init__(self, firefox):
        env = dict(os.environ, NAVIGERA_FIREFOX=firefox)
        self.p = subprocess.Popen(["node", os.path.join(ROOT, "bench/ladder/contenders/firefox_library.mjs"), "puppeteer"],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env,
                                  start_new_session=True)
        r = json.loads(self.p.stdout.readline())
        if not r.get("ok"):
            raise SystemExit(f"puppeteer: {r}")
        self.info = r["info"]

    def call(self, **req):
        t0 = time.perf_counter()
        self.p.stdin.write(json.dumps(req) + "\n")
        self.p.stdin.flush()
        r = json.loads(self.p.stdout.readline())
        ms = (time.perf_counter() - t0) * 1000.0
        if not r.get("ok"):
            raise SystemExit(f"puppeteer {req['op']}: {r}")
        return ms, r.get("value")

    def close(self):
        try:
            self.call(op="close")
        except Exception:
            pass
        try:
            os.killpg(self.p.pid, 9)
        except ProcessLookupError:
            pass


def nv_prefs():
    src = open(os.path.join(ROOT, "src/wd/bidi.rs")).read()
    return re.search(r'const PREFS: &str = r#"(.*?)"#;', src, re.S).group(1)


def main():
    exe, firefox, base, rounds, out_path, pp_profile = sys.argv[1:7]
    rounds = int(rounds)
    url = f"{base}/page_a.html"
    tmp = tempfile.mkdtemp(prefix="gotosplit-")
    fis0 = os.path.join(tmp, "fis0.js")
    open(fis0, "w").write('user_pref("fission.webContentIsolationStrategy", 0);\n')
    pp_userjs = os.path.join(pp_profile, "user.js")
    out = open(out_path, "w")

    def emit(**row):
        out.write(json.dumps(row) + "\n")
        out.flush()

    nvs = {
        "A": Nv(exe, firefox, tmp, "A", {}),
        "B": Nv(exe, firefox, tmp, "B", {"NV_EXP_NO_PRELOAD": "1"}),
        "C": Nv(exe, firefox, tmp, "C", {"NV_EXP_DROP_EVENTS": "all"}),
        "D": Nv(exe, firefox, tmp, "D", {"NV_EXP_NO_STATE": "1"}),
        "E": Nv(exe, firefox, tmp, "E", {"NV_EXP_NO_PRELOAD": "1", "NV_EXP_DROP_EVENTS": "all", "NV_EXP_NO_STATE": "1"}),
        "F": Nv(exe, firefox, tmp, "F", {"NV_EXP_EXTRA_PREFS": fis0}),
        "G": Nv(exe, firefox, tmp, "G", {"NV_EXP_EXTRA_PREFS": pp_userjs}),
    }
    # Raw clients: navigera's launch, and Puppeteer's.
    nvp = os.path.join(tmp, "raw-nv-profile")
    os.makedirs(nvp)
    open(os.path.join(nvp, "user.js"), "w").write(nv_prefs())
    raw_env = dict(os.environ, MOZ_CRASHREPORTER_DISABLE="1")
    raw_env.pop("MOZ_REMOTE_SETTINGS_DEVTOOLS", None)
    raws = {"nv": Raw(firefox, ["--remote-debugging-port=0", "--profile", nvp, "--no-remote", "--new-instance",
                               "--headless", "about:blank"], nvp, raw_env)}
    ppp = os.path.join(tmp, "raw-pp-profile")
    shutil.copytree(pp_profile, ppp)
    raws["pp"] = Raw(firefox, ["--headless", "about:blank", "--remote-debugging-port=0", "--profile", ppp], ppp, dict(os.environ))
    pp = Pp(firefox)
    emit(kind="info", pp=pp.info, firefox=subprocess.run([firefox, "--version"], capture_output=True, text=True).stdout.strip())
    try:
        for n in nvs.values():
            n.run("goto", url)
            n.title()
        nvs["A"].inside({}, 0, None)
        # The request the CLI sends, for the socket arm.
        nvs["A"].goto_cli(url)
        nvs["A"].inside({}, 0, time.time() * 1000)
        for r in raws.values():
            r.goto(url, "C")
        pp.call(op="goto", url=url)
        arms = ["nv-cli", "nv-sock", "nv-nopre", "nv-nosub", "nv-nostate", "nv-bare", "nv-fis0", "nv-pprefs",
                "raw-nv-C", "raw-nv-I", "raw-pp-C", "raw-pp-I", "pp"]
        if os.environ.get("GOTOSPLIT_ARMS"):
            arms = [a for a in arms if a in os.environ["GOTOSPLIT_ARMS"].split(",")]
        nv_of = {"nv-cli": "A", "nv-sock": "A", "nv-nopre": "B", "nv-nosub": "C", "nv-nostate": "D", "nv-bare": "E",
                 "nv-fis0": "F", "nv-pprefs": "G"}
        rng = random.Random(11)
        titles = {}
        for rnd in range(rounds):
            order = arms[rnd % len(arms):] + arms[:rnd % len(arms)]
            if rnd % 2:
                order.reverse()
            for arm in order:
                for i in range(GOTOS):
                    time.sleep(rng.random() * FRAME)
                    row = {"kind": "goto", "arm": arm, "round": rnd, "i": i}
                    if arm in nv_of:
                        n = nvs[nv_of[arm]]
                        if arm == "nv-sock":
                            ms = n.goto_sock(url)
                            n.inside(row, ms)
                        else:
                            ms, pre = n.goto_cli(url)
                            n.inside(row, ms, pre)
                        t = n.title()
                    elif arm.startswith("raw-"):
                        _, which, mode = arm.split("-")
                        ms = raws[which].goto(url, mode)
                        t = raws[which].title()
                    else:
                        ms, _ = pp.call(op="goto", url=url)
                        _, t = pp.call(op="eval", expr="document.title")
                    titles.setdefault(arm, set()).add(str(t))
                    row["ms"] = round(ms, 3)
                    emit(**row)
        emit(kind="titles", **{a: sorted(t) for a, t in titles.items()})
    finally:
        for n in nvs.values():
            n.close()
        for r in raws.values():
            r.close()
        pp.close()


if __name__ == "__main__":
    if sys.argv[1] == "--summarize":
        summarize(sys.argv[2])
    else:
        main()
