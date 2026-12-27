#!/usr/bin/env python3
"""Browser-driver ladder: same scripted session, CDP drivers, one table.

Contenders (each drives the same headless Chrome on the same fixture pages):
  nv-serve        navigera serve on Chrome (this repo: from-scratch Rust CDP engine;
                  bench.yml builds the static musl binary the releases ship)
  nv-baseline     the same, another build for an A/B ($NAVIGERA_BASELINE)
  nv-edge         navigera serve on Microsoft Edge
  nv-brave        navigera serve on Brave
  nv-lightpanda   navigera serve on Lightpanda (a headless engine of its own)
  nv-moli         navigera serve on Moli ($MOLI_BIN), another such engine
  nv-obscura      navigera serve on Obscura ($OBSCURA_BIN), another such engine
  playwright      playwright-core + channel:chrome (Node)
  playwright-bun  the same script run by Bun
  puppeteer       puppeteer-core (Node)
  chromiumoxide   chromiumoxide (native Rust CDP)
  chromey         chromey, the maintained chromiumoxide fork (native Rust CDP)
  chromedp        chromedp (native Go CDP)
  gorod           go-rod (native Go CDP)
  gorod-shell     go-rod on chrome-headless-shell ($SHELL_BIN): nv-shell's pair

Engine variants (nv-edge/nv-brave/nv-lightpanda/nv-moli/nv-obscura) are skipped
gracefully when their binary is not installed (env EDGE_BIN / BRAVE_BIN /
MOLI_BIN / OBSCURA_BIN / lightpanda shim).

Three measurements:
  session   full 12-op scripted session, best-of-N wall
  eval      warm eval round-trip micro (200x `() => document.title`)
  cold      cold start: launch -> new page -> one eval -> close, median of 15

Accounting (house style, cf. gruppera bench-200m.yml):
  * wall     perf_counter around the run (best of N)
  * driver CPU: the driver process's OWN utime+stime, read from
    /proc/<pid>/stat while it is a zombie (waitid WNOWAIT), before reaping.
    NOT wait4's rusage: that is RUSAGE_BOTH, i.e. it also contains every
    descendant the driver reaped. Drivers that wait() on their Chrome child
    (navigera, chromedp, puppeteer, playwright) were charged Chrome's CPU
    and peak RSS that way; drivers that leave Chrome to be reaped elsewhere
    (go-rod's leakless helper, chromiumoxide) were not. The reaped-children
    share is still recorded as `cpu_reaped_s` for transparency.
  * driver peak RSS: VmHWM of the driver process itself, sampled every
    20 ms from /proc (VmHWM is monotonic, so the last sample is the peak up
    to <=20 ms before exit). For nv-* the driver is the `navigera` child
    of contenders/nv_serve.py, measured the same way there.
  * browser CPU: the browser process tree below each driver run (found by
    parent links, so helpers like go-rod's leakless are crossed), sampled
    every 50 ms in the timed runs: summed CPU deltas. Approximate.
  * browser memory: the same tree in separate runs of the same session
    (--mem-reps, interleaved like the timed ones), whose timings are not
    used: every process's PSS (shared pages split, not double counted) read
    in one sweep every 50 ms, the run's peak sweep, the median over runs.
    Each run's sweeps, process by process, go to pss-<name>-m<rep>.json.

Correctness: every contender must produce identical normalized
`extract_a.json` and identical `counts` (titles, card counts, filter
result, row count). The ladder aborts the table on mismatch.

Env:
  NAVIGERA   path to the release navigera binary (required)
  CHROME_BIN     chrome executable (required)
  LADDER_BASE    fixture server base URL (set by this script itself)
  LADDER_REPS    session repetitions (default 3)
  LADDER_BUILDS  directory of build_contender.py records: a compiled
                 contender runs only when its record says this build passed
                 and the binary is the one it built; its version comes from
                 the record (unset: the binaries already in contenders/)

Outputs (in --out-dir): results.json, table.md, publish.json (every run, the
median, and the version of every contender and browser), per-contender
artifacts.
"""
import argparse
import http.server
import json
import math
import os
import re
import socketserver
import statistics
import subprocess
import sys
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from agent_steps import first_page_ms, step_ms  # noqa: E402  (same directory)

# navigera prints compact output by default; this reads its JSON lines.
os.environ.setdefault("NAVIGERA_OUTPUT", "json")

HERE = Path(__file__).resolve().parent
CONTENDERS = HERE / "contenders"
FIXTURES = HERE / "fixtures"

# navigera engine variants populated by main(): name -> extra nv_serve.py args.
# e.g. {"nv-serve": [], "nv-edge": ["--engine", "chrome", "--chromium", "/path"]}
NAVIGERA_ENGINE_ARGS: dict[str, list[str]] = {}

# navigera binary per nv-* contender (default $NAVIGERA). The A/B
# contender `nv-baseline` runs a second build ($NAVIGERA_BASELINE, e.g.
# master) on the same machine in the same run — the only fair way to judge a
# perf change, since GitHub runners vary between runs.
NAVIGERA_BINARY: dict[str, str] = {}


def runner_image():
    """The runner image this run is on, as GitHub's image names it
    (ImageOS ubuntu24 -> ubuntu-24.04, plus ImageVersion), or None off
    GitHub. The docs print it: `ubuntu-latest` moves between images."""
    name, version = os.environ.get("ImageOS", ""), os.environ.get("ImageVersion", "")
    m = re.fullmatch(r"ubuntu(\d\d)", name)
    name = f"ubuntu-{m.group(1)}.04" if m else name
    return f"{name}, image {version}" if name and version else name or None


def parse_phases(text: str) -> dict:
    """navigera's `NAVIGERA_TIMINGS {...}` shutdown line, if present."""
    for line in text.splitlines():
        if line.startswith("NAVIGERA_TIMINGS "):
            try:
                return json.loads(line[len("NAVIGERA_TIMINGS "):])
            except ValueError:
                return {}
    return {}

# Contenders that did not run, with the reason — printed in table.md so a
# missing row is never silent.
SKIPPED: dict[str, str] = {}

# Compiled contenders -> the build_contender.py record that built their
# binary (gorod-shell runs the gorod binary), and the versions key each
# library reports under.
COMPILED = {"chromiumoxide": "chromiumoxide", "chromey": "chromey", "chromedp": "chromedp",
            "gorod": "gorod", "gorod-shell": "gorod"}
BUILD_VERSION_KEYS = {"chromiumoxide": "chromiumoxide", "chromey": "chromey",
                      "chromedp": "chromedp", "gorod": "go-rod"}
# Compiled contenders this run did not build, with why: they are not
# measured, their cells read "build failed" and no version is reported.
BUILD_FAILED: dict[str, str] = {}


def load_build_records(builds_dir: Path) -> dict[str, dict]:
    records = {}
    for name in set(COMPILED.values()):
        try:
            records[name] = json.loads((builds_dir / f"{name}.json").read_text())
        except (OSError, ValueError):
            pass
    return records


def build_failure(record: dict | None, binary: str) -> str | None:
    """Why a compiled contender's binary is not this run's build, or None."""
    import hashlib
    if record is None:
        return "build failed (no build record from this run)"
    if record.get("exit") != 0:
        if record.get("exit") is None:
            return f"build failed ({record.get('error') or 'no binary'})"
        return f"build failed (exit {record['exit']})"
    try:
        digest = hashlib.sha256(Path(binary).read_bytes()).hexdigest()
    except OSError:
        return "build failed (its binary is gone)"
    if digest != record.get("sha256"):
        return "build failed (the binary is not the one this run built)"
    return None


def drop_failed_builds(contenders: dict[str, list[str]], records: dict[str, dict]) -> None:
    """Move every compiled contender whose binary this run did not build
    from `contenders` to BUILD_FAILED."""
    for name, record_name in COMPILED.items():
        argv = contenders.get(name)
        if argv is None:
            continue
        why = build_failure(records.get(record_name), argv[-1])
        if why:
            BUILD_FAILED[name] = why
            contenders.pop(name)


def build_versions(records: dict[str, dict]) -> dict[str, str]:
    """Each compiled library's version from the build that ran; none for a
    failed build or a binary that is not that build."""
    return {key: records[name]["version"] for name, key in BUILD_VERSION_KEYS.items()
            if name in records and records[name].get("exit") == 0 and records[name].get("version")
            and name not in BUILD_FAILED}


def build_failed_rows(names, cols: int) -> list[str]:
    """Table rows for contenders that were not measured: the reason in the
    first cell, a dash in the other cols - 1."""
    return [f"| `{n}` | {BUILD_FAILED[n]} |" + " — |" * (cols - 1) for n in names if n in BUILD_FAILED]

# Experimental contenders: a failure in any stage, or a correctness mismatch,
# is recorded in the table instead of aborting the ladder. Lightpanda is a
# single-tab engine and runs the session's second page in the same tab.
EXPERIMENTAL = {"nv-lightpanda", "nv-moli", "nv-obscura"}
NOTES: dict[str, list[str]] = {}
# The ops A/B verdicts of this run, per engine (ab_verdict), for the table.
AB_VERDICTS: dict[str, list[dict]] = {}

# Process name the sampler should attribute to each contender's browser
# (Edge/Brave run under their own binary names, not Chrome's).
BROWSER_TAGS = {"nv-edge": "msedge", "nv-brave": "brave", "nv-lightpanda": "lightpanda",
                "nv-shell": "chrome-headless-shell", "nv-moli": "moli", "nv-obscura": "obscura"}

OPTIONAL_SCENARIOS = ("eval", "cold", "realworld", "browse", "agent", "parallel", "ops")

# Matched-operation per-call stage: one call per op, warm session.
OPS = ("goto", "fill", "click", "click-submit", "read-text", "snapshot",
       "screenshot", "screenshot-720", "form-batch", "click-first", "snapshot-first",
       "snapshot-again", "click-after-read", "click-other", "click-large",
       "click-large-first", "goto-later")
# Two cells of one call at two places in the round, named so a reader
# tells them apart: goto is the round's first op after the launch,
# goto-later the same goto as the round's last op.
OP_LABELS = {"goto": "first after launch", "goto-later": "later in the session"}


def op_name(op: str) -> str:
    """An op as the tables name it: `op`, and its OP_LABELS note if any."""
    return f"`{op}` ({OP_LABELS[op]})" if op in OP_LABELS else f"`{op}`"


# The default-viewport screenshot captures each tool's own viewport (different
# pixel counts), so the losses compare screenshot-720 (one viewport) instead.
OPS_NOT_RANKED = ("screenshot",)
# Two rounds of 5 reps each, second round in reverse tool order: a slow
# minute shifts every tool alike, and the cell is the median of 10.
# --ops-rounds raises the rounds (alternating order, 5 reps each) for a
# noisy cell; the bound keeps the stage's time in hand.
#
# An A/B narrowed to the cells it decides on (--ops-cells) spends its time
# there: up to 40 rounds of up to 40 reps (--ops-rounds 24x20). In three
# A/B runs (50920823315, 50950710689, 50980003665) a click cell's noise was
# almost all between one session's reps (sd 0.8-1.5 ms; between sessions
# 0-0.4; the arms of one round hardly moved together), so it takes more
# reps, not another order of the arms, to see a smaller change. The bound
# on an arm's reps keeps the stage inside the job.
OPS_ROUNDS = 2
OPS_REPS_PER_ROUND = 5
OPS_ROUNDS_MAX = 12
OPS_NARROW_MAX = 40
OPS_ARM_REPS_MAX = 2500
# A capture answers on Chrome's 60 Hz frame grid: one frame (~17 ms) or two
# (~31 ms), by the phase the request lands on. ops_agent.py jitters each
# rest by a seeded offset in [0, 1/60 s), the same for every tool, so every
# tool meets the same phases; ten such reps split between the two modes and
# their median jumps from one to the other, so these ops rank by the mean
# (the expected time over the phase). Their cells also give the one-frame
# share: reps under ONE_FRAME_MS.
OPS_MEAN_RANKED = ("screenshot-720",)
SHOT_OPS = ("screenshot", "screenshot-720")
ONE_FRAME_MS = 24.0
# The seed of this run's rest offsets and the offsets (ms) per op and rep,
# set by bench_ops for publish.json.
OPS_REST: dict = {}


def ops_rest_seed() -> int:
    """LADDER_REST_SEED, else the run id, else a fresh one; recorded."""
    import random
    for key in ("LADDER_REST_SEED", "GITHUB_RUN_ID"):
        if os.environ.get(key, "").isdigit():
            return int(os.environ[key])
    return random.SystemRandom().randrange(2 ** 31)


def ops_rounds_arg(text: str) -> tuple[int, int]:
    """--ops-rounds: R or RxN, R rounds of N reps per op (default 5), as
    whole numbers; ops_size_error bounds them once the cells are known."""
    m = re.fullmatch(r"([0-9]{1,4})(?:x([0-9]{1,4}))?", text.strip(), re.ASCII)
    if not m or not int(m[1]) or (m[2] and not int(m[2])):
        raise argparse.ArgumentTypeError(
            f"{text!r}: give R (rounds of {OPS_REPS_PER_ROUND} reps per op, e.g. 6) or RxN "
            f"(R rounds of N reps, e.g. 24x20, with --ops-cells); default {OPS_ROUNDS}")
    return int(m[1]), int(m[2] or OPS_REPS_PER_ROUND)


def ops_cells_arg(text: str) -> tuple[str, ...]:
    """--ops-cells: op names, comma-separated, in the round's own order
    whatever order they are given in; empty = every op."""
    want = {x.strip() for x in text.split(",") if x.strip()}
    unknown = sorted(want - set(OPS))
    if unknown:
        raise argparse.ArgumentTypeError(
            f"no op named {', '.join(unknown)}; the ops are {', '.join(OPS)}")
    return tuple(op for op in OPS if op in want) or OPS


def ops_size_error(rounds: int, reps: int, cells: tuple[str, ...]) -> str | None:
    """Why this many rounds, reps and cells is too long a stage, and what
    to change; None when it fits."""
    if cells == OPS:
        if reps != OPS_REPS_PER_ROUND or rounds > OPS_ROUNDS_MAX:
            return (f"--ops-rounds {rounds}x{reps} on every op: at most {OPS_ROUNDS_MAX} rounds of "
                    f"{OPS_REPS_PER_ROUND} reps; for more, name the ops that decide with --ops-cells")
    elif rounds > OPS_NARROW_MAX or reps > OPS_NARROW_MAX:
        return (f"--ops-rounds {rounds}x{reps}: at most {OPS_NARROW_MAX} rounds and "
                f"{OPS_NARROW_MAX} reps a round")
    total = rounds * reps * len(cells)
    if total > OPS_ARM_REPS_MAX:
        return (f"--ops-rounds {rounds}x{reps} on {len(cells)} ops is {total} reps per arm, more than "
                f"{OPS_ARM_REPS_MAX}: fewer rounds, reps or --ops-cells")
    return None


def ops_rank_ms(op: str, cell: dict):
    """The statistic op's losses rank by: the mean for OPS_MEAN_RANKED,
    else the median."""
    return cell.get("mean_ms") if op in OPS_MEAN_RANKED else cell.get("median_ms")

# Parallel agents: how many sessions are held open at once.
PARALLEL_NS = (1, 4, 8)


def is_nv(name: str) -> bool:
    """True for navigera contenders (nv-serve, nv-edge, ...)."""
    return name in NAVIGERA_ENGINE_ARGS

CLK_TCK = os.sysconf("SC_CLK_TCK")


def read_proc_stat(pid: int):
    """(utime+stime in seconds, rss_kb) for pid, or None."""
    try:
        with open(f"/proc/{pid}/stat", "rb") as f:
            parts = f.read().rsplit(b")", 1)[1].split()
        utime = int(parts[11])
        stime = int(parts[12])
        with open(f"/proc/{pid}/statm", "rb") as f:
            rss_pages = int(f.read().split()[1])
        page_kb = os.sysconf("SC_PAGE_SIZE") // 1024
        return (utime + stime) / CLK_TCK, rss_pages * page_kb
    except (FileNotFoundError, ProcessLookupError, IndexError, ValueError):
        return None


def chrome_pids(chrome_tag: str) -> list[int]:
    pids = []
    for pid in os.listdir("/proc"):
        if not pid.isdigit():
            continue
        try:
            with open(f"/proc/{pid}/cmdline", "rb") as f:
                cmd = f.read().replace(b"\0", b" ").decode(errors="replace")
        except (FileNotFoundError, ProcessLookupError):
            continue
        # Match the browser binary itself (all contenders launch the same
        # chrome); renderer/utility children carry the same basename.
        # Contenders launch with --remote-debugging-pipe or
        # --remote-debugging-port, so don't filter on either.
        argv0 = cmd.split(" ", 1)[0]
        if argv0 == chrome_tag or argv0.endswith("/" + chrome_tag):
            pids.append(int(pid))
    return pids


def kill_stray_chrome(chrome_tag: str) -> None:
    """Best-effort cleanup so one contender's browser can't pollute the next."""
    strays = set(chrome_pids(chrome_tag))
    strays.update(pid for pid, (_, name) in proc_table().items()
                  if name.startswith(BROWSER_PREFIXES) and pid != os.getpid())
    for pid in strays:
        try:
            os.kill(pid, 15)
        except (ProcessLookupError, PermissionError):
            pass
    # It runs before every rep: wait only when something was left, and only
    # until it has gone.
    deadline = time.monotonic() + 1.0
    while strays and time.monotonic() < deadline:
        strays = {p for p in strays if Path(f"/proc/{p}").exists() and not is_zombie(p)}
        time.sleep(0.05)


def is_zombie(pid: int) -> bool:
    try:
        with open(f"/proc/{pid}/stat", "rb") as f:
            return f.read().rsplit(b")", 1)[1].split()[0] == b"Z"
    except (OSError, IndexError):
        return True


# Process names (comm) that belong to a browser: Chrome's processes are
# "chrome" (crashpad "chrome_crashpad"), Edge "msedge", Brave "brave".
BROWSER_PREFIXES = ("chrome", "google-chrome", "msedge", "brave", "lightpanda", "moli", "obscura")


def proc_table() -> dict[int, tuple[int, str]]:
    """pid -> (ppid, comm) for every visible process.

    comm (the executable's name, kernel-maintained) rather than argv[0]:
    Chromium rewrites its child processes' command lines into one
    space-joined string, so an argv[0] basename can come out as a fragment
    of some later --flag=/path argument (Edge's tree went missing that way)."""
    table = {}
    for d in os.listdir("/proc"):
        if not d.isdigit():
            continue
        try:
            with open(f"/proc/{d}/stat", "rb") as f:
                ppid = int(f.read().rsplit(b")", 1)[1].split()[1])
            with open(f"/proc/{d}/comm", "rb") as f:
                comm = f.read().strip().decode(errors="replace")
        except (OSError, ValueError, IndexError):
            continue
        table[int(d)] = (ppid, comm)
    return table


def browser_descendants(root: int, table: dict[int, tuple[int, str]]) -> list[int]:
    """Browser processes anywhere below `root` (through helpers like go-rod's
    leakless or nv_serve.py -> navigera)."""
    kids: dict[int, list[int]] = {}
    for pid, (ppid, _) in table.items():
        kids.setdefault(ppid, []).append(pid)
    found, stack = [], [root]
    while stack:
        for child in kids.get(stack.pop(), []):
            stack.append(child)
            if table[child][1].startswith(BROWSER_PREFIXES):
                found.append(child)
    return found


def browser_pids(root: int) -> list[int]:
    """Every browser process belonging to the current run.

    Descendants of the driver, plus any browser process not under it: some
    launchers (the Edge stub) exit and leave the real browser reparented to
    init, outside the driver's tree. Contenders run one at a time and
    kill_stray_chrome() clears leftovers before each one, so every browser
    process alive during a run is that run's."""
    table = proc_table()
    pids = set(browser_descendants(root, table))
    pids.update(pid for pid, (_, name) in table.items() if name.startswith(BROWSER_PREFIXES))
    return sorted(pids)


ROLLUP_KEYS = {b"Rss": "rss", b"Pss": "pss", b"Pss_Anon": "pss_anon", b"Pss_File": "pss_file",
               b"Pss_Shmem": "pss_shmem", b"Private_Clean": "private", b"Private_Dirty": "private"}


def rollup_kb(pid: int) -> dict[str, int] | None:
    """pid's /proc/<pid>/smaps_rollup in kB: pss (shared pages split across
    the processes that map them, so a tree's sum counts each page once; RSS
    double counts) and its anon/file/shmem parts, private (pages no other
    process maps: what the process's exit would free) and rss. None when it
    can't be read (gone, or a kernel without smaps_rollup)."""
    out = {"private": 0}
    try:
        with open(f"/proc/{pid}/smaps_rollup", "rb") as f:
            for line in f:
                key, _, rest = line.partition(b":")
                name = ROLLUP_KEYS.get(key)
                if name:  # Private_Clean and Private_Dirty add up
                    out[name] = out.get(name, 0) + int(rest.split()[0])
    except (OSError, ValueError, IndexError):
        return None
    return out if "pss" in out else None


def pss_kb(pid: int) -> int | None:
    """PSS of pid in kB (rollup_kb), else its RSS, else None."""
    rollup = rollup_kb(pid)
    if rollup is not None:
        return rollup["pss"]
    sample = read_proc_stat(pid)
    return sample[1] if sample else None


def process_type(pid: int) -> str:
    """Chromium's --type of pid (renderer, gpu-process, zygote...), the
    utility's --utility-sub-type last part (network, storage...), or
    browser for the main process (and single-process engines)."""
    try:
        with open(f"/proc/{pid}/cmdline", "rb") as f:
            # Chromium may rewrite its argv into one space-joined string.
            args = f.read().replace(b"\0", b" ").decode(errors="replace").split()
    except OSError:
        return "?"
    kind = next((a.split("=", 1)[1] for a in args if a.startswith("--type=")), "browser")
    if kind == "utility":
        sub = next((a.split("=", 1)[1] for a in args if a.startswith("--utility-sub-type=")), "")
        if sub:
            kind += ":" + sub.split(".")[0]
    return kind


# LADDER_PSS_MS: how often the memory runs sweep every browser process's PSS
# (a multiple of the 50 ms tick). The timed runs read no PSS at all: a read
# walks the target's mappings under its mmap lock.
PSS_MS = max(50, int(os.environ.get("LADDER_PSS_MS") or 50))


class BrowserSampler(threading.Thread):
    """Samples every browser process of one driver run (see browser_pids)
    every 50 ms: summed CPU deltas, and with `pss` the peak summed PSS. Same
    rule for every contender (the old name-matching sampler saw only
    Chrome's main process, but every msedge/brave process, with RSS double
    counting).

    PSS is summed only within one sweep, which reads every live process on
    the same tick: a process's PSS falls when another starts mapping its
    shared pages, so a newcomer's reading added to older readings of the
    rest counts those pages twice. (The sampler before read PSS every 250 ms
    and a newcomer at first sight, and summed the mix: up to tens of MB too
    high for a browser that starts processes mid-session.) A sweep runs every
    PSS_MS, and whenever a browser process appears, so a short run (e.g.
    Lightpanda's ~0.2 s session) still gets one."""

    def __init__(self, root_pid: int, interval: float = 0.05, pss: bool = False,
                 trace: list | None = None):
        super().__init__(daemon=True)
        self.root_pid = root_pid
        self.interval = interval
        self.pss = pss
        # With a list: each sweep as {"t": s since start, "procs": [[pid,
        # type, pss, pss_anon, pss_file, pss_shmem, private, rss] kB...]}.
        self.trace = trace
        self.cpu_s = 0.0
        self.peak_pss_kb = 0
        # Sweeps that read any process: how many chances the peak had to be
        # seen (a short session gets few).
        self.pss_reads = 0
        self._stop_event = threading.Event()
        self._prev: dict[int, float] = {}
        self._types: dict[int, str] = {}

    def run(self):
        t0 = time.perf_counter()
        stride = max(1, round(PSS_MS / 50))
        tick = 0
        while not self._stop_event.is_set():
            pids = browser_pids(self.root_pid)
            sweep = self.pss and (tick % stride == 0 or any(p not in self._types for p in pids))
            tick += 1
            for pid in pids:
                sample = read_proc_stat(pid)
                if sample is None:
                    continue
                cpu, _ = sample
                prev = self._prev.get(pid)
                if prev is not None and cpu >= prev:
                    self.cpu_s += cpu - prev
                elif prev is None:
                    self.cpu_s += cpu  # first sight: count what it already used
                self._prev[pid] = cpu
            if sweep:
                t = time.perf_counter() - t0
                procs = []
                for pid in pids:
                    if pid not in self._types:
                        self._types[pid] = process_type(pid) if self.trace is not None else ""
                    r = rollup_kb(pid)
                    if r is None:
                        v = pss_kb(pid)  # no smaps_rollup: RSS stands in
                        if v is None:
                            continue
                        r = {"pss": v, "rss": v, "private": 0}
                    procs.append([pid, self._types[pid], r["pss"], r.get("pss_anon", 0),
                                  r.get("pss_file", 0), r.get("pss_shmem", 0), r["private"], r.get("rss", 0)])
                if procs:
                    self.pss_reads += 1
                    self.peak_pss_kb = max(self.peak_pss_kb, sum(p[2] for p in procs))
                    if self.trace is not None:
                        self.trace.append({"t": round(t, 4), "procs": procs})
            self._stop_event.wait(self.interval)

    def stop(self):
        self._stop_event.set()
        self.join()


def zombie_cpu_s(pid: int) -> tuple[float, float] | None:
    """(own utime+stime, reaped-children cutime+cstime) for an exited, not yet
    reaped pid. /proc/<pid>/stat of a zombie carries the final totals."""
    try:
        with open(f"/proc/{pid}/stat", "rb") as f:
            parts = f.read().rsplit(b")", 1)[1].split()
        own = (int(parts[11]) + int(parts[12])) / CLK_TCK
        reaped = (int(parts[13]) + int(parts[14])) / CLK_TCK
        return own, reaped
    except (FileNotFoundError, ProcessLookupError, IndexError, ValueError):
        return None


def vm_hwm_kb(pid: int) -> int | None:
    """Peak RSS (VmHWM) of pid itself, or None (gone / zombie)."""
    try:
        with open(f"/proc/{pid}/status", "rb") as f:
            for line in f:
                if line.startswith(b"VmHWM:"):
                    return int(line.split()[1])
    except (FileNotFoundError, ProcessLookupError, ValueError, IndexError):
        pass
    return None


class HwmSampler(threading.Thread):
    """Tracks one process's own VmHWM until stopped."""

    def __init__(self, pid: int, interval: float = 0.02):
        super().__init__(daemon=True)
        self.pid = pid
        self.interval = interval
        self.peak_kb = 0
        self._stop_event = threading.Event()

    def run(self):
        while not self._stop_event.is_set():
            v = vm_hwm_kb(self.pid)
            if v and v > self.peak_kb:
                self.peak_kb = v
            self._stop_event.wait(self.interval)

    def stop(self):
        self._stop_event.set()
        self.join()


def run_once(argv, env, timeout_s, chrome_tag=None, detail=None, pss_trace=None) -> tuple[float, float, int, bytes]:
    """Run argv with a hard timeout; return (wall_s, cpu_s, maxrss_kb, stdout).

    cpu_s is the driver's OWN CPU (zombie /proc read, see module doc);
    maxrss_kb is its own sampled VmHWM. If `detail` is a dict it receives
    `cpu_reaped_s` (CPU of descendants the driver reaped) and the raw wait4
    numbers, so the old RUSAGE_BOTH figures stay inspectable.
    On timeout the child is killed and RuntimeError raised.
    """
    t0 = time.perf_counter()
    proc = subprocess.Popen(argv, env=env, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE)
    hwm = HwmSampler(proc.pid)
    hwm.start()
    # pss_trace (a list): a memory run, whose sweeps go into the list.
    browser = BrowserSampler(proc.pid, pss=pss_trace is not None, trace=pss_trace)
    browser.start()
    # Drain pipes concurrently so a chatty driver can't block on a full pipe.
    bufs = {"out": b"", "err": b""}

    def _drain(stream, key):
        bufs[key] = stream.read()

    drains = [threading.Thread(target=_drain, args=(proc.stdout, "out"), daemon=True),
              threading.Thread(target=_drain, args=(proc.stderr, "err"), daemon=True)]
    for t in drains:
        t.start()
    while True:
        # WNOWAIT: observe the exit but leave the zombie in place so its
        # /proc/<pid>/stat (own vs reaped-children CPU) is still readable.
        info = os.waitid(os.P_PID, proc.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT)
        if info is not None and info.si_pid == proc.pid:
            break
        if time.perf_counter() - t0 > timeout_s:
            # Persistent ops endpoints have their own process groups so they can
            # clean up their browser without touching another arm. On a hard
            # outer timeout, stop those groups before their parent disappears.
            if len(argv) > 1 and Path(argv[1]).name == "ops_agent.py":
                import signal
                table = proc_table()
                descendants, pending = [], [proc.pid]
                while pending:
                    parent = pending.pop()
                    children = [pid for pid, (ppid, _) in table.items() if ppid == parent]
                    descendants.extend(children)
                    pending.extend(children)
                for pid in descendants:
                    try:
                        if os.getpgid(pid) == pid:
                            os.killpg(pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
            proc.kill()
            hwm.stop()
            browser.stop()
            try:
                os.wait4(proc.pid, 0)
            except ChildProcessError:
                pass
            if chrome_tag:
                kill_stray_chrome(chrome_tag)
            raise RuntimeError(f"{argv[:2]} timed out after {timeout_s}s")
        time.sleep(0.005)
    wall = time.perf_counter() - t0
    hwm.stop()
    browser.stop()
    cpu = zombie_cpu_s(proc.pid)
    _, status, ru = os.wait4(proc.pid, 0)
    proc.returncode = os.waitstatus_to_exitcode(status)
    for t in drains:
        t.join(timeout=30)  # a leaked grandchild holding the pipe can't hang us
    out = bufs["out"]
    err = bufs["err"].decode(errors="replace")[-20000:]
    code = proc.returncode
    if code != 0:
        out_tail = out.decode(errors="replace")[-20000:]
        raise RuntimeError(f"{argv[:2]} exited {code}\nSTDERR:\n{err}\nSTDOUT:\n{out_tail}")
    own_cpu, reaped_cpu = cpu if cpu else (ru.ru_utime + ru.ru_stime, float("nan"))
    if detail is not None:
        detail["phases"] = parse_phases(bufs["err"].decode(errors="replace"))
        detail["browser_cpu_s"] = browser.cpu_s
        detail["browser_pss_kb"] = browser.peak_pss_kb
        detail["browser_pss_reads"] = browser.pss_reads
        detail["cpu_reaped_s"] = reaped_cpu
        detail["wait4_cpu_s"] = ru.ru_utime + ru.ru_stime
        detail["wait4_maxrss_kb"] = ru.ru_maxrss
    return wall, own_cpu, hwm.peak_kb or ru.ru_maxrss, out


def percentile(xs: list[float], q: float) -> float:
    if not xs:
        return float("nan")
    s = sorted(xs)
    return s[min(len(s) - 1, int(len(s) * q))]


def bench_session(name: str, argv: list[str], env: dict, out_dir: Path,
                  reps, chrome_tag: str, timeout_s: int, memory: bool = False) -> dict:
    """`reps`: how many, or which rep numbers to run (the ladder interleaves
    contenders one rep at a time); likewise `rep_ids` below. `memory`: runs
    that sweep the browser's PSS (their files are -m<rep>, not -r<rep>);
    the timed runs read none."""
    runs = []
    for rep in (range(reps) if isinstance(reps, int) else reps):
        rid = f"m{rep}" if memory else f"r{rep}"
        extract = out_dir / f"extract_a-{name}-{rid}.json"
        shot = out_dir / f"shot-{name}-{rid}.png"
        stats = out_dir / f"stats-{name}-{rid}.json"
        run_env = {
            **env,
            "LADDER_EXTRACT_OUT": str(extract),
            "LADDER_SHOT_OUT": str(shot),
        }
        if is_nv(name):
            run_env["LADDER_STATS_OUT"] = str(stats)
            cmd = [sys.executable, str(CONTENDERS / "nv_serve.py"),
                   "--mode", "session", "--stats-out", str(stats),
                   "--extract-out", str(extract), "--shot-out", str(shot),
                   *NAVIGERA_ENGINE_ARGS[name]]
        else:
            cmd = argv
        detail: dict = {}
        trace: list | None = [] if memory else None
        wall, cpu, rss, out = run_once(cmd, run_env, timeout_s, chrome_tag, detail, trace)
        if memory:
            with open(out_dir / f"pss-{name}-{rid}.json", "w", encoding="utf-8") as f:
                json.dump({"contender": name, "rep": rep, "pss_ms": PSS_MS, "sweeps": trace}, f)
        if is_nv(name):
            # navigera's own CPU/RSS come from nv_serve.py, which measures
            # its navigera child exactly like run_once measures drivers.
            with open(stats, encoding="utf-8") as f:
                bst = json.load(f)
            # Tool wall is the navigera process's own wall (launch ->
            # quit); the Python parent's spawn overhead is excluded, matching
            # the node contenders where wall == driver process wall.
            wall, cpu, rss = bst["wall_s"], bst["cpu_s"], bst["maxrss_kb"]
            detail["cpu_reaped_s"] = bst.get("cpu_reaped_s", float("nan"))
            detail["phases"] = bst.get("phases") or {}
            counts = bst["counts"]
            if os.environ.get("LADDER_PROFILE") == "1":
                print(out.decode(), flush=True)
        else:
            counts = json.loads(out.decode().splitlines()[0])["counts"]
        runs.append({
            "wall_s": wall, "cpu_s": cpu, "maxrss_kb": rss,
            "cpu_reaped_s": detail.get("cpu_reaped_s", float("nan")),
            "phases": detail.get("phases") or {},
            "browser_cpu_s": detail.get("browser_cpu_s", float("nan")),
            "browser_pss_kb": detail.get("browser_pss_kb", 0),
            "browser_pss_reads": detail.get("browser_pss_reads", 0),
            "counts": counts, "extract": str(extract),
        })
        if memory:
            print(f"  [memory] {name} rep {rep + 1}: "
                  f"browser-pss {detail.get('browser_pss_kb', 0) / 1024:.0f} MB "
                  f"({detail.get('browser_pss_reads', 0)} sweeps)", flush=True)
        else:
            print(f"  [session] {name} rep {rep + 1}: "
                  f"wall {wall:.2f}s driver-cpu {cpu:.2f}s", flush=True)
    best = min(runs, key=lambda r: r["wall_s"])
    return {"runs": runs, "best": best}


def bench_eval(name: str, argv: list[str], env: dict, out_dir: Path,
               chrome_tag: str, timeout_s: int, rep_ids=range(3)) -> dict:
    """Warm eval round-trip: 200 evals, report mean/p95 of the best session."""
    sessions = []
    for rep in rep_ids:
        stats = out_dir / f"evalstats-{name}-r{rep}.json"
        run_env = {**env, "LADDER_N_EVAL": "200"}
        if is_nv(name):
            run_env["LADDER_STATS_OUT"] = str(stats)
            cmd = [sys.executable, str(CONTENDERS / "nv_serve.py"),
                   "--mode", "eval", "--stats-out", str(stats), "--n-eval", "200",
                   *NAVIGERA_ENGINE_ARGS[name]]
        else:
            cmd = argv + ["eval"]
        wall, cpu, rss, out = run_once(cmd, run_env, timeout_s, chrome_tag)
        engine: list[float] = []
        if is_nv(name):
            with open(stats, encoding="utf-8") as f:
                st = json.load(f)
            lat = st["eval_ms"]
            engine = st.get("eval_engine_ms") or []
        else:
            lat = json.loads(out.decode().splitlines()[1])["eval_ms"]
        sessions.append({"mean_ms": sum(lat) / len(lat),
                         "p95_ms": percentile(lat, 0.95),
                         "wall_s": wall, "n": len(lat),
                         # navigera's own (engine-side) round trip, without
                         # the stdin/stdout hop to its client.
                         **({"engine_mean_ms": sum(engine) / len(engine),
                             "engine_p95_ms": percentile(engine, 0.95)} if engine else {})})
        print(f"  [eval] {name} rep {rep + 1}/3: "
              f"mean {sum(lat) / len(lat):.2f} ms p95 {percentile(lat, 0.95):.2f} ms",
              flush=True)
    best = min(sessions, key=lambda s: s["mean_ms"])
    return {"sessions": sessions, "best": best}


def bench_realworld(name: str, argv: list[str], env: dict, out_dir: Path,
                    chrome_tag: str, rep_ids=range(3)) -> dict:
    """Real-world scenario on https://example.com (all contenders).

    goto -> title/h1/paragraph evals -> quit. Checks the extracted facts and
    reports wall time. Best of 3. Network failures mark ok=False instead of
    failing the whole ladder (external dependency).
    """
    runs = []
    for rep in rep_ids:
        stats = out_dir / f"realworld-{name}-r{rep}.json"
        run_env = {**env, "LADDER_STATS_OUT": str(stats)}
        if is_nv(name):
            cmd = [sys.executable, str(CONTENDERS / "nv_serve.py"),
                   "--mode", "realworld", "--stats-out", str(stats),
                   *NAVIGERA_ENGINE_ARGS[name]]
        else:
            cmd = argv + ["realworld"]
        try:
            wall, cpu, rss, out = run_once(cmd, run_env, 120, chrome_tag)
        except RuntimeError as e:
            print(f"  [realworld] {name} rep {rep + 1}/3: FAILED ({e})", flush=True)
            runs.append({"wall_s": float("nan"), "cpu_s": float("nan"),
                         "maxrss_kb": 0, "ok": False, "title": None, "h1": None})
            continue
        if is_nv(name):
            with open(stats, encoding="utf-8") as f:
                doc = json.load(f)
            rw = doc["realworld"]
            # navigera's own wall, as the session row takes it: the Python
            # parent's start-up is not navigera's.
            wall, cpu, rss = doc["wall_s"], doc["cpu_s"], doc["maxrss_kb"]
        else:
            rw = json.loads(out.decode().splitlines()[0])["realworld"]
        # Title is the primary correctness signal; h1 may be missing if the
        # DOM isn't fully parsed yet when we eval (static page, no JS).
        ok = rw.get("title") == "Example Domain"
        runs.append({"wall_s": wall, "cpu_s": cpu, "maxrss_kb": rss,
                     "ok": ok, "title": rw.get("title"), "h1": rw.get("h1")})
        print(f"  [realworld] {name} rep {rep + 1}/3: wall {wall:.2f}s ok={ok}", flush=True)
    ok_runs = [r for r in runs if r["ok"]]
    best = min(ok_runs, key=lambda r: r["wall_s"]) if ok_runs else runs[0]
    return {"runs": runs, "best": best}


def bench_browse(name: str, argv: list[str], env: dict, out_dir: Path,
                 chrome_tag: str, rep_ids=range(3)) -> dict:
    """Real-world gentle browsing: GitHub awesome list + trending (all contenders).

    goto -> scroll in steps -> extract -> goto trending -> click-through.
    Correctness: awesome title contains "awesome", links > 100, scroll
    positions strictly increasing, trending has repo cards, top-3 names
    non-empty, click navigates to a github.com/<owner>/<repo> URL.
    Network failures mark ok=False instead of failing the ladder.
    Best of 3.
    """
    runs = []
    for rep in rep_ids:
        stats = out_dir / f"browse-{name}-r{rep}.json"
        run_env = {**env, "LADDER_STATS_OUT": str(stats)}
        if is_nv(name):
            cmd = [sys.executable, str(CONTENDERS / "nv_serve.py"),
                   "--mode", "browse", "--stats-out", str(stats),
                   *NAVIGERA_ENGINE_ARGS[name]]
        else:
            cmd = argv + ["browse"]
        try:
            wall, cpu, rss, out = run_once(cmd, run_env, 180, chrome_tag)
        except RuntimeError as e:
            print(f"  [browse] {name} rep {rep + 1}/3: FAILED ({e})", flush=True)
            runs.append({"wall_s": float("nan"), "cpu_s": float("nan"),
                         "maxrss_kb": 0, "ok": False})
            continue
        if is_nv(name):
            with open(stats, encoding="utf-8") as f:
                doc = json.load(f)
            facts = doc["realworld"]["facts"]
            # navigera's own wall, as the session row takes it.
            wall, cpu, rss = doc["wall_s"], doc["cpu_s"], doc["maxrss_kb"]
        else:
            facts = json.loads(out.decode().splitlines()[0])["realworld"]["facts"]
        reason = browse_failure(facts)
        ok = reason is None
        runs.append({"wall_s": wall, "cpu_s": cpu, "maxrss_kb": rss, "ok": ok,
                     "reason": reason,
                     "facts": {k: v for k, v in facts.items()
                               if k in ("awesome_title", "trending_title",
                                        "trending_top3", "trending_clicked_url",
                                        "awesome_scroll_ys")}})
        print(f"  [browse] {name} rep {rep + 1}/3: wall {wall:.2f}s ok={ok}"
              + (f" ({reason})" if reason else ""), flush=True)
    ok_runs = [r for r in runs if r["ok"]]
    best = min(ok_runs, key=lambda r: r["wall_s"]) if ok_runs else runs[0]
    return {"runs": runs, "best": best}


def browse_failure(f: dict) -> str | None:
    """Why the gentle-browsing facts fail validation (None = they pass).

    Returning the reason, not just a bool, is what lets a failing live-site
    run be diagnosed from the results alone."""
    try:
        if "awesome" not in (f.get("awesome_title") or "").lower():
            return f"awesome title {f.get('awesome_title')!r}"
        if not isinstance(f.get("awesome_links"), int) or f["awesome_links"] < 100:
            return f"awesome links {f.get('awesome_links')!r}"
        # Each contender scrolls with behavior:'instant'. GitHub sets CSS
        # scroll-behavior:smooth, so a plain scrollBy() is still animating
        # when scrollY is read ([0, 0, 724, ...]) and the check raced it.
        ys = f.get("awesome_scroll_ys") or []
        if len(ys) != 5 or not all(b > a for a, b in zip(ys, ys[1:])):
            return f"scroll ys not increasing {ys!r}"
        if not isinstance(f.get("trending_repos"), int) or f["trending_repos"] < 1:
            return f"trending repos {f.get('trending_repos')!r} (title {f.get('trending_title')!r})"
        top3 = f.get("trending_top3") or []
        if len(top3) != 3 or not all(isinstance(t, str) and "/" in t for t in top3):
            return f"trending top3 {top3!r}"
        url = f.get("trending_clicked_url") or ""
        if "github.com/" not in url or "trending" in url:
            return f"clicked url {url!r}"
        return None
    except Exception as e:
        return f"facts unreadable: {e}"


def check_browse_facts(f: dict) -> bool:
    """Validate the gentle-browsing scenario facts."""
    return browse_failure(f) is None


def bench_cold(name: str, argv: list[str], env: dict, chrome_tag: str,
               rep_ids=range(5)) -> dict:
    """Cold start: launch -> new page -> one eval -> close. Best of 5."""
    runs = []
    for rep in rep_ids:
        if is_nv(name):
            # one-shot mode: process start + browser launch + one eval + close
            # (nv_serve.py-only args like --navigera don't apply here)
            extra = [a for a in NAVIGERA_ENGINE_ARGS[name] if a not in ("--navigera", NAVIGERA_BINARY.get(name))]
            cmd = [NAVIGERA_BINARY.get(name, env["NAVIGERA"]), "eval", "--expression",
                   "() => 1 + 1", *extra]
            # nv-serve / nv-baseline (chrome) need --chromium; variants carry it
            if name in ("nv-serve", "nv-baseline"):
                cmd += ["--chromium", env["CHROME_BIN"]]
            run_env = {**env, "NAVIGERA_TIMINGS": "1"}
        else:
            cmd = argv + ["cold"]
            run_env = env
        detail: dict = {}
        wall, cpu, rss, _ = run_once(cmd, run_env, 120, chrome_tag, detail)
        runs.append({"wall_s": wall, "cpu_s": cpu, "maxrss_kb": rss,
                     "phases": detail.get("phases") or {}})
        print(f"  [cold] {name} rep {rep + 1}/5: wall {wall:.2f}s", flush=True)
    best = min(runs, key=lambda r: r["wall_s"])
    return {"runs": runs, "best": best}


AGENT_DAEMON_MARKERS = (b"agent-browser", b"playwright-cli", b"@playwright/cli",
                        b"playwright-mcp", b"@playwright/mcp", b"chrome-devtools-mcp",
                        # browser-use's harness daemon (BU_NAME namespaced).
                        b"browser-use", b"browser-harness",
                        # navigera's shared-browser host (0.6.5+) outlives a
                        # session's `quit` by its grace period, like the
                        # daemons above.
                        b"browser-host")

# Sessions per agent tool. The tools are within a few ms of each other per
# step, less than one session varies: medians of these, not the best one.
AGENT_REPS = 9


def kill_agent_daemons() -> None:
    """agent-browser / playwright-cli leave their daemons idling after
    `close`, and navigera its shared browser's host; stop them (and any MCP
    server) so each rep starts cold."""
    me = os.getpid()
    for pid, (_, name) in proc_table().items():
        if pid == me:
            continue
        hit = name.startswith("agent-browser")
        if not hit:
            try:
                with open(f"/proc/{pid}/cmdline", "rb") as f:
                    cmd = f.read()
                hit = any(m in cmd for m in AGENT_DAEMON_MARKERS) and b"cli_agent.py" not in cmd
            except OSError:
                continue
        if hit:
            try:
                os.kill(pid, 9)
            except (ProcessLookupError, PermissionError):
                pass


def bench_agent(tools: dict[str, list[str]], env: dict, out_dir: Path,
                chrome_tag: str, expected: dict, base_extract: str | None) -> dict:
    """Agent-style CLI scenario (contenders/cli_agent.py): every step is its own
    process against a warm background session. Medians of AGENT_REPS runs."""
    # Interleaved like the ladder's reps: each tool's first run, then each
    # tool's second in the reverse order, and so on.
    runs_by: dict[str, list] = {name: [] for name in tools}
    for rep in range(AGENT_REPS):
        for name in (list(tools) if rep % 2 == 0 else list(reversed(list(tools)))):
            extra = tools[name]
            runs = runs_by[name]
            kill_stray_chrome(chrome_tag)
            kill_agent_daemons()
            extract = out_dir / f"agent-extract-{name}-r{rep}.json"
            shot = out_dir / f"agent-shot-{name}-r{rep}.png"
            cmd = [sys.executable, str(CONTENDERS / "cli_agent.py"), *extra,
                   "--extract-out", str(extract), "--shot-out", str(shot)]
            try:
                _, _, _, out = run_once(cmd, env, 300, chrome_tag)
            except RuntimeError as e:
                print(f"  [agent] {name} rep {rep + 1}/{AGENT_REPS}: FAILED ({e})", flush=True)
                runs.append({"ok": False, "error": " ".join(str(e).split())[-400:]})
                continue
            doc = json.loads(out.decode().strip().splitlines()[-1])
            counts = doc["counts"]
            exp = {"title_a": expected["title_a"], "cards_a": expected["cards_a"],
                   "visible": expected["visible_after_filter_widget"],
                   "title_b": expected["title_b"], "rows_b": expected["rows_b"]}
            ok = counts == exp and (base_extract is None
                                    or normalized_extract(str(extract)) == base_extract)
            first, step = first_page_ms(doc["steps"]), step_ms(doc["steps"])
            runs.append({"ok": ok, "wall_s": doc["wall_s"], "steps": doc["steps"],
                         "total_wall_s": doc.get("total_wall_s"), "calls": doc.get("calls"),
                         "first_page_ms": first, "step_ms": step,
                         "snapshot_bytes": doc["snapshot_bytes"],
                         "snapshot_b_bytes": doc.get("snapshot_b_bytes"), "counts": counts})
            print(f"  [agent] {name} rep {rep + 1}/{AGENT_REPS}: wall {doc['wall_s']:.2f}s"
                  + (f" first page {first:.0f} ms, step {step:.1f} ms" if step else "") + f" ok={ok}", flush=True)
    kill_agent_daemons()
    results = {}
    for name, runs in runs_by.items():
        good = [r for r in runs if r.get("ok")]
        results[name] = {"runs": runs, "mid": agent_medians(good) if good else (runs[0] if runs else {})}
    return results


def agent_medians(good: list[dict]) -> dict:
    """One tool's sessions as one: every time the median over them (each
    step's too), the rest (counts, sizes, calls) as in the last, which the
    gate holds equal."""
    out = dict(good[-1])
    for key in ("wall_s", "total_wall_s", "first_page_ms", "step_ms"):
        have = [r[key] for r in good if r.get(key) is not None]
        out[key] = statistics.median(have) if have else None
    by_op = [{s["op"]: s["ms"] for s in r["steps"]} for r in good]
    out["steps"] = [{"op": s["op"], "ms": round(statistics.median(m[s["op"]] for m in by_op if s["op"] in m), 2)}
                    for s in good[-1]["steps"]]
    return out


def bench_parallel(tools: dict[str, str], env: dict, chrome_tag: str) -> dict:
    """Parallel agents (contenders/parallel.py): N sessions of one tool open
    at once, each on the listing page after a snapshot. Memory is every
    process the run started (browsers, daemons, MCP servers, session
    servers), summed as PSS so shared pages count once, at its peak over a
    second of sampling; the driver script itself is left out."""
    results: dict = {}
    for label, tool in tools.items():
        rows = []
        for n in PARALLEL_NS:
            kill_stray_chrome(chrome_tag)
            kill_agent_daemons()
            before = set(proc_table())
            proc = subprocess.Popen([sys.executable, str(CONTENDERS / "parallel.py"), "--tool", tool,
                                     "--n", str(n)], env=env, stdin=subprocess.PIPE,
                                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            row = {"n": n}
            try:
                line = proc.stdout.readline()
                ready = json.loads(line) if line.strip() else {}
                if not ready.get("ready"):
                    raise RuntimeError(f"not ready: {line.strip()[:200]} {proc.stderr.read()[-600:]}")
                peak_kb, browsers = 0, 0
                for _ in range(5):
                    table = proc_table()
                    new = [pid for pid in table if pid not in before and pid != proc.pid]
                    peak_kb = max(peak_kb, sum(pss_kb(pid) or 0 for pid in new))
                    browsers = max(browsers, len({pid for pid in new
                                                  if table[pid][1].startswith(BROWSER_PREFIXES)}))
                    time.sleep(0.25)
                row.update({"pss_mb": round(peak_kb / 1024, 1), "browser_procs": browsers,
                            "up_s": round(ready["up_s"], 3), "session_ms": ready["session_ms"]})
                proc.stdin.write("\n")
                proc.stdin.flush()
                proc.wait(timeout=120)
            except Exception as e:
                proc.kill()
                proc.wait()
                row["error"] = " ".join(str(e).split())[-400:]
            print(f"  [parallel] {label} x{n}: " + (f"{row['pss_mb']:.0f} MB, up {row['up_s']:.2f}s"
                                                    if "pss_mb" in row else f"FAILED {row['error']}"), flush=True)
            rows.append(row)
        results[label] = rows
    kill_stray_chrome(chrome_tag)
    kill_agent_daemons()
    return results


AA_LABEL = "navigera (A/A)"
FF_BASELINE_LABEL = "navigera Firefox (baseline)"
FF_AA_LABEL = "navigera Firefox (A/A)"
# Each ops A/B: engine, this build's arm, the baseline build's arm and the
# A/A arm (this build named as the baseline is). The Firefox one is judged
# apart from the Chrome one: another engine, another browser's noise.
AB_ARMS = (("Chrome", "navigera", "navigera (baseline)", AA_LABEL),
           ("Firefox", "navigera Firefox", FF_BASELINE_LABEL, FF_AA_LABEL))
# The baseline and A/A arms are yardsticks for an A/B, not rivals: no loss
# or ranking is counted against them.
AB_YARDSTICKS = {arm for _, _, base, aa in AB_ARMS for arm in (base, aa)}
AB_RESAMPLES = 4000


def median_ci(xs: list[float], seed: int) -> tuple[float, float, float]:
    """The median of `xs` and its 95% percentile-bootstrap interval
    (a fixed seed: the same data give the same interval)."""
    import random
    rng = random.Random(seed)
    meds = sorted(statistics.median(rng.choices(xs, k=len(xs))) for _ in range(AB_RESAMPLES))
    return statistics.median(xs), meds[int(0.025 * AB_RESAMPLES)], meds[int(0.975 * AB_RESAMPLES) - 1]


def round_diffs(head: dict, other: dict) -> list[float]:
    """Per round, this build's median minus the other arm's (rounds where
    both have one)."""
    return [a - b for a, b in zip(head.get("round_ms") or [], other.get("round_ms") or [])
            if a is not None and b is not None]


def ab_verdict(ops_results: dict, head: str = "navigera",
               base: str = "navigera (baseline)", aa: str = AA_LABEL) -> list[dict]:
    """Per op: this build (arm `head`) against the baseline (`base`),
    judged by the A/A (`aa`); AB_ARMS names each engine's three arms.

    The unit is the round (a session per arm per round): d = this build's
    round median - the other arm's. The A/B and the A/A (this build
    against itself, run as the baseline is) each get the median d and its
    95% bootstrap interval. An A/A whose interval leaves out 0 means the
    run favours one slot (the same build reads differently as the
    baseline does): nothing is called. Otherwise a change is called when
    the A/B interval leaves out 0 and the A/B median is past the A/A's
    widest bound: what the same build differs from itself by in this run
    is the noise floor."""
    arms = [ops_results.get(label) for label in (head, base, aa)]
    if not all(arms):
        return []
    out = []
    for i, op in enumerate(OPS):
        cells = [r["cells"].get(op) or {} for r in arms]
        if any(c.get("not_run") for c in cells):
            # Left out by --ops-cells: no verdict, and no row for one.
            continue
        ab, same = round_diffs(cells[0], cells[1]), round_diffs(cells[0], cells[2])
        if len(ab) < 3 or len(same) < 3:
            out.append({"op": op, "verdict": f"not judged ({min(len(ab), len(same))} paired rounds)"})
            continue
        d, lo, hi = median_ci(ab, seed=2 * i)
        a, alo, ahi = median_ci(same, seed=2 * i + 1)
        floor = max(abs(alo), abs(ahi))
        if alo > 0 or ahi < 0:
            verdict = "not judged: the A/A differs from itself (a slot bias)"
        elif hi < 0 and d < -floor:
            verdict = "faster"
        elif lo > 0 and d > floor:
            verdict = "slower"
        else:
            verdict = "no change resolved"
        out.append({"op": op, "rounds": len(ab), "ab_ms": [round(d, 2), round(lo, 2), round(hi, 2)],
                    "aa_ms": [round(a, 2), round(alo, 2), round(ahi, 2)], "verdict": verdict})
    return out


def ab_verdict_lines(verdicts_by_engine: dict) -> list[str]:
    """The table's A/B section: one table per engine (Chrome and Firefox
    apart), each op's verdict with the A/B and A/A medians and intervals."""
    lines = []
    for engine, head, base, aa in AB_ARMS:
        verdicts = verdicts_by_engine.get(engine)
        if not verdicts:
            continue
        lines.append(f"### ops A/B on {engine}: `{head}` - `{base}`, judged by `{aa}`")
        lines.append("")
        lines.append("Per round, this build's median minus the other arm's; the median of "
                     "those and its 95% bootstrap interval, ms. A change is called only when "
                     "the A/B interval leaves out 0 and its median is past the A/A's widest bound.")
        lines.append("")
        lines.append("| op | verdict | A/B ms [95%] | A/A ms [95%] | rounds |")
        lines.append("|---|---|---|---|---|")
        for v in verdicts:
            if "ab_ms" in v:
                d, lo, hi = v["ab_ms"]
                a, alo, ahi = v["aa_ms"]
                lines.append(f"| {op_name(v['op'])} | {v['verdict']} | {d:+.2f} [{lo:+.2f}, {hi:+.2f}] | "
                             f"{a:+.2f} [{alo:+.2f}, {ahi:+.2f}] | {v['rounds']} |")
            else:
                lines.append(f"| {op_name(v['op'])} | {v['verdict']} | — | — | — |")
        lines.append("")
    return lines


def ops_loss_lines(ops_results: dict, ops_cols: list[str]) -> list[str]:
    """Per navigera arm, the ops where another tool's complete cell beat its
    own (the table's losses). An A/B's baseline build and A/A are
    yardsticks, never rivals."""
    lines = []
    for baseline in ("navigera", "navigera Firefox", NV_VIBIUM_FIREFOX):
        if baseline not in ops_results:
            continue
        losses = []
        for op in OPS:
            if op in OPS_NOT_RANKED:
                continue
            own = ops_results[baseline]["cells"][op]
            if not own.get("complete"):
                continue
            for other in ops_cols:
                # navigera on another Firefox build is not a rival, nor
                # an A/B's baseline build or A/A.
                if other == baseline or other in AB_YARDSTICKS or (
                        NV_VIBIUM_FIREFOX in (other, baseline) and other.startswith("navigera")):
                    continue
                cell = ops_results[other]["cells"][op]
                stat = "mean " if op in OPS_MEAN_RANKED else ""
                if cell.get("complete") and ops_rank_ms(op, cell) < ops_rank_ms(op, own):
                    losses.append(f"{op_name(op)}: {other} {stat}{ops_rank_ms(op, cell):.1f} ms "
                                  f"vs {ops_rank_ms(op, own):.1f} ms")
        lines.append(f"Losses for `{baseline}` (complete cells only; "
                     "screenshot at one viewport, `screenshot-720`):")
        lines.extend(f"- {loss}" for loss in losses)
        if not losses:
            lines.append("- None measured.")
    return lines


def merge_ops_cell(merged: dict, cell: dict) -> None:
    """Add one round's transcript cell for an op to the tool's merged cell."""
    if cell.get("not_run"):
        merged["not_run"] = cell["not_run"]
    merged["runs_ms"].extend(cell.get("runs_ms") or [])
    # The round's own median: the A/B verdict's unit (see ab_verdict).
    runs = cell.get("runs_ms") or []
    merged.setdefault("round_ms", []).append(round(statistics.median(runs), 3) if runs else None)
    merged["calls"] = cell.get("calls", 1)
    merged["errors"].extend(cell.get("errors") or [])
    # What the screenshot ops captured: PNG size and dpr; and
    # browser-use's viewport reads before and after its settle.
    for key in ("png", "dpr", "settled"):
        for v in cell.get(key) or []:
            if v not in merged.setdefault(key, []):
                merged[key].append(v)
    # The PNG file size of every passing rep, both rounds in order.
    if cell.get("png_bytes"):
        merged.setdefault("png_bytes", []).extend(cell["png_bytes"])
    if not cell.get("ok"):
        merged["ok"] = False


def finish_ops_cell(merged: dict, expected_reps: int, round_errors: list[str],
                    op: str = "") -> None:
    """Median, mean, rep counts and completeness of a tool's merged op cell
    (and a screenshot cell's one-frame share)."""
    runs = merged["runs_ms"]
    merged["median_ms"] = round(statistics.median(runs), 2) if runs else None
    merged["mean_ms"] = round(statistics.fmean(runs), 2) if runs else None
    if op in SHOT_OPS and runs:
        merged["one_frame"] = sum(1 for x in runs if x < ONE_FRAME_MS)
    if merged.get("png_bytes"):
        merged["png_bytes_median"] = round(statistics.median(merged["png_bytes"]))
    merged["reps"] = len(runs)
    merged["expected_reps"] = expected_reps
    # Complete only with every expected rep and no round error: a
    # round that failed outright cannot leave a complete cell
    # behind, even for ops that passed in the other round.
    complete = (len(runs) == expected_reps and not merged["errors"]
                and not round_errors)
    merged["complete"] = complete
    merged["incomplete"] = (not complete and bool(runs))
    merged["ok"] = complete
    if not runs and not merged.get("not_run"):
        merged["errors"].append("no passing reps in either round")
    if not merged["errors"]:
        merged.pop("errors")


# navigera on the Firefox Vibium manages (VIBIUM_FIREFOX): the same build
# as Vibium's arm, so navigera against Vibium compares one browser build.
NV_VIBIUM_FIREFOX = "navigera Firefox (Vibium build)"
OPS_FIREFOX_LIBS = (("Playwright Firefox Node API", "pwff-node"),
                    ("Playwright Firefox Bun API", "pwff-bun"),
                    ("Puppeteer Firefox BiDi API", "ppff"),
                    ("WebdriverIO Firefox BiDi API", "wdioff"),
                    ("Vibium Firefox API", "vibiumff"))
OPS_CLI_TOOLS = (
    ("agent-browser", "ab", "AGENT_BROWSER", "agent-browser", "npm i -g agent-browser"),
    ("playwright-cli", "pw", "PLAYWRIGHT_CLI", "playwright-cli", "npm i -g @playwright/cli"),
    ("Playwright MCP", "pwmcp", "PLAYWRIGHT_MCP", "playwright-mcp", "npm i -g @playwright/mcp"),
    ("Chrome DevTools MCP", "cdmcp", "CHROME_DEVTOOLS_MCP", "chrome-devtools-mcp",
     "npm i -g chrome-devtools-mcp"),
    ("browser-use", "bu", "BROWSER_USE", "browser-use", "pip install 'browser-use[cli]'"),
)


def ops_slug(label: str) -> str:
    """An ops arm's tag: its transcript name and its name in --only."""
    return (label.lower().replace(" ", "-").replace("(", "")
            .replace(")", "").replace("/", "-"))


OPS_ARM_SLUGS = {ops_slug(label) for label in (
    *(arm for arms in AB_ARMS for arm in arms[1:]), NV_VIBIUM_FIREFOX,
    *(t[0] for t in OPS_CLI_TOOLS), *(t[0] for t in OPS_FIREFOX_LIBS))}


def bench_ops(contenders: dict, env: dict, out_dir: Path, chrome_tag: str,
              expected: dict, ops_only: set[str] | None = None,
              rounds: int = OPS_ROUNDS, reps: int = OPS_REPS_PER_ROUND,
              ops: tuple[str, ...] = OPS) -> tuple[dict, dict]:
    """Matched-operation per-call stage: one call per op, warm
    session, median of rounds x reps (default 2 x 5) per cell.

    Rounds are the OUTER loop and tools the inner loop: odd rounds run the
    tools in order, even rounds in REVERSED tool order, so no tool always runs
    first or last and a slow first round cannot bias one tool. Each tool
    runs contenders/ops_agent.py once per round (`reps` reps); the cell
    merges every round. A tool that is not installed, or whose session will
    not start, is recorded in the skipped map with the reason — never as a
    zero.

    Completeness: a cell is complete only with all rounds x reps
    expected reps and no round errors. Partial samples stay in the cell
    (runs_ms, incomplete=true) and are shown as 'incomplete (n/N)' in the
    table, but are left out of rankings, ratios and the losses page.

    ops_only (arm slugs from --only, e.g. navigera-firefox): run only those
    arms; empty runs every arm available. ops (--ops-cells): run only
    these; the other cells say they were not run.
    """
    import shutil

    tools: dict[str, list[str]] = {}
    if "nv-serve" in contenders:
        tools["navigera"] = ["--tool", "nv"]
        if "nv-baseline" in contenders:
            tools["navigera (baseline)"] = ["--tool", "nv", "--navigera",
                                            NAVIGERA_BINARY["nv-baseline"]]
            # The yardstick: this build again, named as the baseline is
            # (--navigera), so the A/B is judged against what the same
            # build differs from itself in this run (ab_verdict).
            tools[AA_LABEL] = ["--tool", "nv", "--navigera", NAVIGERA_BINARY["nv-serve"]]
    for label, tool, env_var, binary, hint in OPS_CLI_TOOLS:
        found = os.environ.get(env_var) or shutil.which(binary)
        if found:
            env[env_var] = found
            tools[label] = ["--tool", tool]
        else:
            SKIPPED[label] = f"not installed ({hint})"
    if os.environ.get("NAVIGERA_FIREFOX"):
        if "nv-serve" in contenders:
            tools["navigera Firefox"] = ["--tool", "nv", "--engine", "firefox"]
            if "nv-baseline" in contenders:
                # The same A/B as Chrome's, on Firefox: the baseline build
                # and the A/A (this build named as the baseline is).
                tools[FF_BASELINE_LABEL] = ["--tool", "nv", "--engine", "firefox", "--navigera",
                                            NAVIGERA_BINARY["nv-baseline"]]
                tools[FF_AA_LABEL] = ["--tool", "nv", "--engine", "firefox", "--navigera",
                                      NAVIGERA_BINARY["nv-serve"]]
            vibium_ff = os.environ.get("VIBIUM_FIREFOX", "")
            if vibium_ff and Path(vibium_ff).exists():
                tools[NV_VIBIUM_FIREFOX] = ["--tool", "nv", "--engine", "firefox",
                                            "--firefox", vibium_ff]
            else:
                SKIPPED[NV_VIBIUM_FIREFOX] = (f"no binary (VIBIUM_FIREFOX={vibium_ff}; "
                                              "`npx vibium --engine firefox paths --json` names it)")
        for label, code in OPS_FIREFOX_LIBS:
            tools[label] = ["--tool", code]
    else:
        SKIPPED["Firefox operations"] = "NAVIGERA_FIREFOX is not set"
    if ops_only:
        # The A/A goes with the baseline: it is that A/B's yardstick.
        for _, _, base, aa in AB_ARMS:
            if ops_slug(base) in ops_only:
                ops_only = ops_only | {ops_slug(aa)}
        for label in list(tools):
            if ops_slug(label) not in ops_only:
                tools.pop(label)
        for slug in sorted(ops_only - {ops_slug(label) for label in tools}):
            # A navigera arm needs nv-serve among the contenders too.
            print(f"== matched operations: --only {slug} not available "
                  "(not installed, no binary, or nv-serve not in --only)", flush=True)
    print("== matched operations: " + ", ".join(tools), flush=True)
    # Per-tool state, created up front so the round loop can fill it.
    # Per-label slug for the transcript tag: two tools can share one
    # --tool code (navigera vs its baseline), so the tag, not the code,
    # is what keeps their transcripts apart in one round dir.
    state: dict[str, dict] = {}
    for label, extra in tools.items():
        slug = ops_slug(label)
        state[label] = {
            "extra": extra, "slug": slug,
            "cells": {op: {"runs_ms": [], "calls": 1, "ok": True, "errors": [],
                           **({} if op in ops else {"not_run": "not in --ops-cells"})}
                      for op in OPS},
            "round_errors": [],
        }
    seed = ops_rest_seed()
    OPS_REST.clear()
    # The rounds go with the offsets: rep k's offset is the same whatever
    # the rounds, so a longer run extends a shorter one's sequence.
    OPS_REST.update({"seed": seed, "frame_ms": round(1000 / 60, 3),
                     "rounds": rounds, "reps_per_round": reps, "offsets_ms": {}})
    print(f"== matched operations: rest offsets seeded {seed}", flush=True)
    for rnd in range(rounds):
        order = list(tools) if rnd % 2 == 0 else list(reversed(list(tools)))
        for label in order:
            st = state[label]
            slug = st["slug"]
            cells = st["cells"]
            round_errors = st["round_errors"]
            kill_stray_chrome(chrome_tag)
            kill_agent_daemons()
            round_dir = out_dir / "ops" / f"r{rnd}"
            round_dir.mkdir(parents=True, exist_ok=True)
            cmd = [sys.executable, str(CONTENDERS / "ops_agent.py"), *st["extra"],
                   "--reps", str(reps), "--ops", ",".join(ops), "--out", str(round_dir),
                   "--tag", slug,
                   "--rest-seed", str(seed), "--rep-offset", str(rnd * reps),
                   "--session", f"ops-{slug}-{rnd}-{os.getpid()}"]
            try:
                _, _, _, out = run_once(cmd, env, 600, chrome_tag)
                doc = json.loads(out.decode().strip().splitlines()[-1])
            except Exception as e:
                round_errors.append(f"round {rnd}: {' '.join(str(e).split())[-400:]}")
                print(f"  [ops] {label} round {rnd + 1}/{rounds}: FAILED ({e})",
                      flush=True)
                continue
            if doc.get("error"):
                round_errors.append(f"round {rnd}: {doc['error'][:400]}")
            # The stdout summary is compact (medians only, no per-rep runs);
            # the transcript file is the record bench_ops merges from. A
            # round with no readable transcript contributes no runs — and is
            # recorded as a round error, never silently merged as zeros.
            try:
                tdoc = json.loads((round_dir / f"ops-{slug}.json")
                                  .read_text(encoding="utf-8"))
            except Exception as e:
                round_errors.append(f"round {rnd}: transcript ops-{slug}.json "
                                    f"unreadable: {' '.join(str(e).split())[-200:]}")
                print(f"  [ops] {label} round {rnd + 1}/{rounds}: FAILED "
                      f"(no transcript)", flush=True)
                continue
            st.setdefault("browser_info", []).append(tdoc.get("browser_info", {}))
            for op, cell in tdoc.get("ops", {}).items():
                merge_ops_cell(cells[op], cell)
                # The same offsets for every tool: the first transcript of
                # the round records them.
                offs = OPS_REST["offsets_ms"].setdefault(op, [])
                if len(offs) == rnd * reps and cell.get("rest_offsets_ms"):
                    offs.extend(cell["rest_offsets_ms"])
            print(f"  [ops] {label} round {rnd + 1}/{rounds}: done", flush=True)
    results: dict[str, dict] = {}
    expected_reps = rounds * reps
    for label, st in state.items():
        cells = st["cells"]
        round_errors = st["round_errors"]
        for op in OPS:
            finish_ops_cell(cells[op], expected_reps, round_errors, op)
        results[label] = {"cells": cells, "browser_info": st.get("browser_info", []),
                          "ok": not round_errors and all(c["ok"] or bool(c.get("not_run")) for c in cells.values()),
                          **({"round_errors": round_errors} if round_errors else {})}
    kill_stray_chrome(chrome_tag)
    kill_agent_daemons()
    return results, {}


def collect_versions(records: dict[str, dict] | None = None) -> dict[str, str]:
    """The version of every contender, tool and browser this run measured.

    Contenders come from semver ranges or @latest (the weekly run measures
    the newest releases), so without this a change between two runs can't
    be traced to a release."""
    import re
    import shutil

    def first_line(argv: list[str]) -> str:
        try:
            r = subprocess.run(argv, capture_output=True, text=True, timeout=30)
        except Exception:
            return ""
        text = (r.stdout or r.stderr or "").strip()
        return text.splitlines()[0].strip() if text else ""

    def first_line_matching(argv: list[str], pattern: str) -> str:
        try:
            r = subprocess.run(argv, capture_output=True, text=True, timeout=60)
        except Exception:
            return ""
        m = re.search(pattern, r.stdout or "", re.M)
        return m.group(1) if m else ""

    v: dict[str, str] = {"navigera": first_line([os.environ["NAVIGERA"], "--version"])}
    if "nv-baseline" in NAVIGERA_ENGINE_ARGS:
        v["nv-baseline"] = first_line([NAVIGERA_BINARY["nv-baseline"], "--version"])
        # A build between releases says the release before it: name its commit.
        if os.environ.get("NAVIGERA_BASELINE_COMMIT"):
            v["nv-baseline"] += f" at {os.environ['NAVIGERA_BASELINE_COMMIT']}"
    for label, env_var in (("chrome", "CHROME_BIN"), ("edge", "EDGE_BIN"), ("brave", "BRAVE_BIN"),
                           ("chrome-headless-shell", "SHELL_BIN"), ("firefox", "NAVIGERA_FIREFOX"),
                           ("firefox-vibium", "VIBIUM_FIREFOX"), ("moli", "MOLI_BIN"), ("obscura", "OBSCURA_BIN")):
        binary = os.environ.get(env_var)
        if binary and Path(binary).exists():
            v[label] = first_line([binary, "--version"])
    lp = shutil.which("lightpanda")
    if lp:
        v["lightpanda"] = first_line([lp, "version"])
    for pkg in ("playwright-core", "playwright", "puppeteer-core", "webdriverio", "vibium"):
        try:
            v[pkg] = json.loads((HERE / "node_modules" / pkg / "package.json").read_text())["version"]
        except (OSError, ValueError, KeyError):
            pass
    if shutil.which("bun"):
        v["bun"] = first_line(["bun", "--version"])
    if records is not None:
        # The versions the builds of this run resolved; none for a failed one.
        v.update(build_versions(records))
    else:
        # Run by hand without build records: the lockfile the last build
        # wrote, and the module versions Go linked into the binary.
        for crate in ("chromiumoxide", "chromey"):
            if not (CONTENDERS / crate / "target" / "release" / f"ladder-{crate}").exists():
                continue
            try:
                lock = (CONTENDERS / crate / "Cargo.lock").read_text()
                m = re.search(r'\[\[package\]\]\nname = "' + crate + r'"\nversion = "([^"]+)"', lock)
                if m:
                    v[crate] = m.group(1)
            except OSError:
                pass
        for label, module, d in (("chromedp", "github.com/chromedp/chromedp", "chromedp"),
                                 ("go-rod", "github.com/go-rod/rod", "gorod")):
            binary = CONTENDERS / d / f"ladder-{d}"
            if binary.exists() and shutil.which("go"):
                out = first_line_matching(["go", "version", "-m", str(binary)],
                                          r"^\s*dep\s+" + re.escape(module) + r"\s+(\S+)")
                if out:
                    v[label] = out
    npm = shutil.which("npm")
    if npm:
        try:
            r = subprocess.run([npm, "ls", "-g", "--depth=0", "--json"], capture_output=True,
                               text=True, timeout=60)
            deps = json.loads(r.stdout or "{}").get("dependencies") or {}
            for pkg in ("agent-browser", "@playwright/cli", "@playwright/mcp", "chrome-devtools-mcp"):
                if deps.get(pkg, {}).get("version"):
                    v[pkg] = deps[pkg]["version"]
        except Exception:
            pass
    bu = shutil.which("browser-use")
    if bu:
        # `browser-use --version` prints the harness version (0.1.13); the
        # package version is the browser-use release (0.13.14).
        try:
            r = subprocess.run(["pip", "show", "browser-use"], capture_output=True,
                               text=True, timeout=30)
            m = re.search(r"^Version: (\S+)", r.stdout or "", re.M)
            v["browser-use"] = m.group(1) if m else first_line([bu, "--version"])
        except Exception:
            v["browser-use"] = first_line([bu, "--version"])
    return v


def normalized_extract(path: str) -> str:
    with open(path, encoding="utf-8") as f:
        data = json.load(f)
    return json.dumps(data, sort_keys=True)


def check_correctness(results: dict, expected: dict) -> None:
    """All contenders must agree with each other and with expected.json."""
    names = list(results)
    base_counts = results[names[0]]["session"]["best"]["counts"]
    for key in ("title_a", "cards_a", "visible", "title_b", "rows_b"):
        exp = expected[{"title_a": "title_a", "cards_a": "cards_a",
                        "visible": "visible_after_filter_widget",
                        "title_b": "title_b", "rows_b": "rows_b"}[key]]
        assert base_counts[key] == exp, f"{names[0]} {key}={base_counts[key]} != expected {exp}"
    base_extract = normalized_extract(results[names[0]]["session"]["best"]["extract"])
    for name in names[1:]:
        try:
            counts = results[name]["session"]["best"]["counts"]
            for key in ("title_a", "cards_a", "visible", "title_b", "rows_b"):
                assert counts[key] == base_counts[key], \
                    f"counts mismatch {name}.{key}: {counts[key]} != {base_counts[key]}"
            ext = normalized_extract(results[name]["session"]["best"]["extract"])
            assert ext == base_extract, f"extract_a.json mismatch for {name}"
            results[name]["correct"] = True
        except AssertionError as e:
            if name not in EXPERIMENTAL:
                raise
            results[name]["correct"] = False
            NOTES.setdefault(name, []).append(f"correctness gate failed: {e}")
    results[names[0]]["correct"] = True
    print("correctness: all gated contenders agree (counts + 500-card extract identical)")


class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


def _live_median(stage: dict) -> str:
    """Median wall of a live-site stage's passing runs (they rank it)."""
    walls = [x["wall_s"] for x in stage["runs"] if x.get("ok") and x.get("wall_s") is not None]
    return f"{statistics.median(walls):.2f}s" if walls else "—"


def _passed(stage: dict) -> str:
    return f"{sum(1 for x in stage['runs'] if x.get('ok'))}/{len(stage['runs'])}"


def write_publish_json(out_dir: Path, results: dict, contenders: dict,
                       reps: int, env_text: str, agent_results: dict | None = None,
                       versions: dict | None = None, parallel_results: dict | None = None,
                       ops_results: dict | None = None, mem_reps: int = 0) -> None:
    """Compact, chart-ready results (publish.json): what a results page or a
    remote agent needs, small enough to ship as check-run annotations."""
    def r3(x):
        return None if x is None or (isinstance(x, float) and math.isnan(x)) else round(x, 4)

    rows = []
    for name in contenders:
        r = results[name]
        sb = r["session"]["best"]
        row = {
            "name": name,
            "experimental": name in EXPERIMENTAL,
            "correct": r.get("correct", False),
            "session": {
                "wall_s": r3(sb["wall_s"]),
                "median_wall_s": r3(statistics.median(x["wall_s"] for x in r["session"]["runs"])),
                "runs_wall_s": [r3(x["wall_s"]) for x in r["session"]["runs"]],
                "driver_cpu_s": r3(sb["cpu_s"]),
                "reaped_child_cpu_s": r3(sb.get("cpu_reaped_s")),
                "driver_rss_mb": r3(sb["maxrss_kb"] / 1024),
                "browser_cpu_s": r3(sb["browser_cpu_s"]),
                # From the memory runs (none: 0): the median peak, each run's
                # peak and its number of sweeps (the spread says how far one
                # reading of the median can be trusted).
                "browser_pss_mb": r3(r.get("memory", {}).get("browser_pss_kb", 0) / 1024),
                "browser_pss_runs_mb": [r3(x.get("browser_pss_kb", 0) / 1024)
                                        for x in r.get("memory", {}).get("runs", [])],
                "browser_pss_reads": [x.get("browser_pss_reads", 0) for x in r.get("memory", {}).get("runs", [])],
            },
        }
        if sb.get("phases"):
            row["session"]["phases_ms"] = sb["phases"]
        if r.get("eval"):
            eb = r["eval"]["best"]
            row["eval"] = {"mean_ms": r3(eb["mean_ms"]), "p95_ms": r3(eb["p95_ms"]),
                           "runs_mean_ms": [r3(x["mean_ms"]) for x in r["eval"]["sessions"]]}
            if "engine_mean_ms" in eb:
                row["eval"]["engine_mean_ms"] = r3(eb["engine_mean_ms"])
                row["eval"]["engine_p95_ms"] = r3(eb["engine_p95_ms"])
        if r.get("cold"):
            cb = r["cold"]["best"]
            row["cold"] = {"wall_s": r3(cb["wall_s"]),
                           "median_wall_s": r3(statistics.median(x["wall_s"] for x in r["cold"]["runs"])),
                           "runs_wall_s": [r3(x["wall_s"]) for x in r["cold"]["runs"]]}
            if cb.get("phases"):
                row["cold"]["phases_ms"] = cb["phases"]
        for key in ("realworld", "browse"):
            if r.get(key):
                b = r[key]["best"]
                ok_walls = [x["wall_s"] for x in r[key]["runs"] if x.get("ok") and x.get("wall_s") is not None]
                row[key] = {"wall_s": r3(b.get("wall_s")), "ok": bool(b.get("ok")),
                            # The median of the passing runs ranks the row.
                            "median_wall_s": r3(statistics.median(ok_walls)) if ok_walls else None,
                            "runs_wall_s": [r3(x.get("wall_s")) for x in r[key]["runs"]],
                            "passed_reps": sum(1 for x in r[key]["runs"] if x.get("ok")),
                            "reps": len(r[key]["runs"])}
                reasons = [x.get("reason") for x in r[key]["runs"] if x.get("reason")]
                if reasons:
                    row[key]["fail_reasons"] = reasons
        rows.append(row)
    doc = {
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "run_id": os.environ.get("GITHUB_RUN_ID"),
        "commit": os.environ.get("GITHUB_SHA"),
        "env": env_text.replace("**", ""),
        "runner": runner_image(),
        "reps": reps,
        "versions": versions or {},
        "contenders": rows,
        "notes": NOTES,
        "skipped": SKIPPED,
        "build_failed": BUILD_FAILED,
        **({"ops_rest": OPS_REST, "op_labels": OP_LABELS} if OPS_REST else {}),
        # Browser memory: separate runs of the session, PSS swept this often.
        "mem_reps": mem_reps,
        "pss_ms": PSS_MS,
        "agent_reps": AGENT_REPS,
        "agent_cli": [
            {"name": name,
             "ok": bool(r["mid"].get("ok")) and all(x.get("ok") for x in r["runs"]),
             "wall_s": r3(r["mid"].get("wall_s")),
             "runs_wall_s": [r3(x.get("wall_s")) for x in r["runs"]],
             "first_page_ms": r3(r["mid"].get("first_page_ms")),
             "step_ms": r3(r["mid"].get("step_ms")),
             "runs_step_ms": [r3(x.get("step_ms")) for x in r["runs"]],
             "total_wall_s": r3(r["mid"].get("total_wall_s")),
             "calls": r["mid"].get("calls"),
             "snapshot_bytes": r["mid"].get("snapshot_bytes"),
             "snapshot_b_bytes": r["mid"].get("snapshot_b_bytes"),
             "steps": r["mid"].get("steps"),
             **({"errors": [x["error"] for x in r["runs"] if x.get("error")]}
                if any(x.get("error") for x in r["runs"]) else {})}
            for name, r in (agent_results or {}).items()
        ],
        "parallel": [{"name": name, "runs": rows} for name, rows in (parallel_results or {}).items()],
        "ops": [{"name": name,
                 "ok": bool(r.get("ok")),
                 "browser_info": r.get("browser_info", []),
                 "cells": {op: {"median_ms": cell.get("median_ms"),
                                "mean_ms": cell.get("mean_ms"),
                                **({"one_frame": cell["one_frame"]} if "one_frame" in cell else {}),
                                "calls": cell.get("calls"),
                                "reps": cell.get("reps"),
                                "expected_reps": cell.get("expected_reps"),
                                "complete": bool(cell.get("complete")),
                                **({"not_run": cell["not_run"]} if cell.get("not_run") else {}),
                                **({"incomplete": True} if cell.get("incomplete") else {}),
                                # The PNG sizes (WxH) and devicePixelRatios captured.
                                **({"png": cell["png"], "dpr": cell.get("dpr", [])}
                                   if cell.get("png") else {}),
                                # The PNG file size per passing rep, and its median.
                                **({"png_bytes": cell["png_bytes"],
                                    "png_bytes_median": cell.get("png_bytes_median")}
                                   if cell.get("png_bytes") else {}),
                                # browser-use screenshot-720: the viewport read
                                # before its settle -> the one the rep starts from.
                                **({"settled": cell["settled"]} if cell.get("settled") else {}),
                                # Partial samples stay in the JSON.
                                "runs_ms": cell.get("runs_ms", []),
                                "ok": bool(cell.get("ok")),
                                **({"errors": cell["errors"]} if cell.get("errors") else {})}
                         for op, cell in r["cells"].items()},
                 **({"round_errors": r["round_errors"]} if r.get("round_errors") else {})}
                for name, r in (ops_results or {}).items()],
    }
    # indent=1 keeps lines short so annotate.py can chunk it.
    (out_dir / "publish.json").write_text(json.dumps(doc, indent=1) + "\n", encoding="utf-8")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out-dir", required=True)
    ap.add_argument("--reps", type=int, default=3)
    ap.add_argument("--mem-reps", type=int, default=5,
                    help="separate session runs that measure browser memory (PSS swept every "
                         "LADDER_PSS_MS, default 50); the timed runs read none")
    # Cold start and the live sites are ranked by median: one lucky run
    # decided a best-of-5 row (cold 2026-11-06: go-rod best 0.225 s vs
    # navigera 0.230 s, medians 0.251 vs 0.240 s), and the live rows carry
    # network jitter. More reps make the median stable.
    ap.add_argument("--cold-reps", type=int, default=15)
    ap.add_argument("--live-reps", type=int, default=9,
                    help="reps of the live-site stages (realworld, browse)")
    ap.add_argument("--only", default="",
                    help="comma-separated contenders to run (default: all), "
                         "e.g. nv-serve,gorod — for fast, narrow CI iterations; "
                         "ops arm slugs (navigera-firefox, vibium-firefox-api, ...) "
                         "narrow the ops stage to those arms")
    ap.add_argument("--ops-rounds", type=ops_rounds_arg, metavar="R[xN]",
                    default=(OPS_ROUNDS, OPS_REPS_PER_ROUND),
                    help=f"rounds of the ops stage, {OPS_REPS_PER_ROUND} reps per op each "
                         f"(1-{OPS_ROUNDS_MAX}, default {OPS_ROUNDS}): more for a noisy cell; "
                         f"RxN = R rounds of N reps, up to {OPS_NARROW_MAX}x{OPS_NARROW_MAX}, "
                         "with --ops-cells")
    ap.add_argument("--ops-cells", type=ops_cells_arg, default=OPS, metavar="OP,OP",
                    help="run only these ops of the ops stage (default: all), for an A/B "
                         "that decides on a few cells: " + ", ".join(OPS))
    ap.add_argument("--check-args", action="store_true",
                    help="check the options and stop (the bench job does, before its builds)")
    ap.add_argument("--scenarios", default=",".join(OPTIONAL_SCENARIOS),
                    help="optional stages besides the always-on session gate: "
                         + ",".join(OPTIONAL_SCENARIOS))
    args = ap.parse_args()
    only = {x.strip() for x in args.only.split(",") if x.strip()}
    # --only may also name ops arms by slug (navigera-firefox,
    # vibium-firefox-api, ...): those narrow the ops stage, the rest name
    # contenders.
    ops_only = only & OPS_ARM_SLUGS
    only -= ops_only
    if ops_only and not only:
        ap.error("--only names ops arms but no contender; add one, e.g. nv-serve "
                 "(the navigera ops arms need it)")
    scenarios = {x.strip() for x in args.scenarios.split(",") if x.strip()}
    unknown = scenarios - set(OPTIONAL_SCENARIOS)
    if unknown:
        ap.error(f"unknown scenarios: {sorted(unknown)}")
    ops_rounds, ops_reps = args.ops_rounds
    if size_error := ops_size_error(ops_rounds, ops_reps, args.ops_cells):
        ap.error(size_error)
    if args.check_args:
        return 0

    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    navigera = os.environ["NAVIGERA"]
    chrome_bin = os.environ["CHROME_BIN"]
    chrome_tag = os.path.basename(chrome_bin)

    # Fixture server on 127.0.0.1, ephemeral port.
    # Threaded: a single-threaded server blocks on the first connection it
    # accepts, and Chrome opens connections it may not use yet (preconnect),
    # so a page's request could wait behind an idle socket until Chrome
    # dropped it.
    socketserver.ThreadingTCPServer.daemon_threads = True
    # Connections that wait to be accepted: 5 unless said, and a page with more
    # parts than that would wait a second (on Windows: be refused).
    socketserver.ThreadingTCPServer.request_queue_size = 128
    server = socketserver.ThreadingTCPServer(
        ("127.0.0.1", 0),
        lambda *a, **k: QuietHandler(*a, directory=str(FIXTURES), **k),
    )
    port = server.server_address[1]
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{port}"
    print(f"fixture server: {base}", flush=True)

    env = {
        **os.environ,
        "LADDER_BASE": base,
        "CHROME_BIN": chrome_bin,
        "NAVIGERA": navigera,
        "DISABLE_TELEMETRY": "1",
        "DO_NOT_TRACK": "1",
    }
    node_dir = CONTENDERS
    # navigera engine variants: name -> (engine flag, env var for binary).
    # Variants are skipped gracefully when their binary is unavailable.
    NAVIGERA_ENGINES = {
        "nv-serve": ("chrome", "CHROME_BIN"),
        "nv-baseline": ("chrome", "CHROME_BIN"),
        "nv-edge": ("chrome", "EDGE_BIN"),
        "nv-brave": ("chrome", "BRAVE_BIN"),
        "nv-shell": ("chrome", "SHELL_BIN"),
        # A/B of the CDP transport in one run: same build over a DevTools
        # WebSocket port instead of the default --remote-debugging-pipe.
        "nv-ws": ("chrome", "CHROME_BIN"),
        "nv-lightpanda": ("lightpanda", None),
        "nv-moli": ("moli", "MOLI_BIN"),
        "nv-obscura": ("obscura", "OBSCURA_BIN"),
    }
    contenders: dict[str, list[str]] = {}
    nv_engine_args: dict[str, list[str]] = {}
    for nv_name, (engine, bin_env) in NAVIGERA_ENGINES.items():
        NAVIGERA_BINARY[nv_name] = navigera
        if nv_name == "nv-baseline":
            baseline = os.environ.get("NAVIGERA_BASELINE")
            if not baseline or not Path(baseline).exists():
                continue  # A/B only on request; not "skipped"
            NAVIGERA_BINARY[nv_name] = baseline
            contenders[nv_name] = []
            NAVIGERA_ENGINE_ARGS[nv_name] = ["--navigera", baseline]
            continue
        if bin_env is not None:
            binary = os.environ.get(bin_env)
            if not binary or not Path(binary).exists():
                print(f"== {nv_name}: skipped (no binary: {bin_env}={binary})", flush=True)
                SKIPPED[nv_name] = f"no binary ({bin_env}={binary})"
                continue
            # nv-serve (chrome) uses CHROME_BIN via env; others pass explicitly
            if nv_name == "nv-serve":
                args_extra = []
            elif nv_name == "nv-ws":
                args_extra = ["--transport", "ws"]
            else:
                args_extra = ["--engine", engine, "--chromium", binary]
        else:
            # lightpanda: needs a working `lightpanda` binary; skip if absent
            # or broken (nightly builds can be flaky).
            import shutil
            import subprocess
            lp = shutil.which("lightpanda")
            lp_ok = False
            if lp:
                try:
                    r = subprocess.run([lp, "version"], capture_output=True,
                                       timeout=10)
                    lp_ok = r.returncode == 0
                except Exception:
                    lp_ok = False
            if not lp_ok:
                print("== nv-lightpanda: skipped (no working lightpanda binary)", flush=True)
                SKIPPED[nv_name] = "no working lightpanda binary"
                continue
            args_extra = ["--engine", engine]
        contenders[nv_name] = []
        NAVIGERA_ENGINE_ARGS[nv_name] = args_extra
    contenders.update({
        "playwright": ["node", str(node_dir / "contender_playwright.mjs")],
        "playwright-bun": ["bun", str(node_dir / "contender_playwright.mjs")],
        "puppeteer": ["node", str(node_dir / "contender_puppeteer.mjs")],
        "chromiumoxide": [str(CONTENDERS / "chromiumoxide" / "target" / "release"
                              / "ladder-chromiumoxide")],
        "chromey": [str(CONTENDERS / "chromey" / "target" / "release" / "ladder-chromey")],
        "chromedp": [str(CONTENDERS / "chromedp" / "ladder-chromedp")],
        "gorod": [str(CONTENDERS / "gorod" / "ladder-gorod")],
    })
    # go-rod on chrome-headless-shell: nv-shell's pair, each tool on its
    # fastest browser. The same go-rod binary; `env` sets the browser and
    # then execs it, so the process measured is go-rod's own.
    shell_bin = os.environ.get("SHELL_BIN")
    gorod_bin = CONTENDERS / "gorod" / "ladder-gorod"
    # bench.yml builds every compiled contender with build_contender.py,
    # which records each build; with the records, a contender whose build
    # failed is reported as such and never run from an older binary.
    builds_dir = os.environ.get("LADDER_BUILDS")
    build_records = load_build_records(Path(builds_dir)) if builds_dir else None
    if shell_bin and Path(shell_bin).exists() and (gorod_bin.exists() or build_records is not None):
        contenders["gorod-shell"] = ["env", f"CHROME_BIN={shell_bin}", str(gorod_bin)]
    else:
        SKIPPED["gorod-shell"] = f"no binary (SHELL_BIN={shell_bin}, {gorod_bin.name})"

    if not shutil.which("bun"):
        SKIPPED["playwright-bun"] = "bun not installed"
        contenders.pop("playwright-bun")

    with open(FIXTURES / "expected.json", encoding="utf-8") as f:
        expected = json.load(f)

    if build_records is not None:
        drop_failed_builds(contenders, build_records)
        for name, why in BUILD_FAILED.items():
            print(f"== {name}: not measured: {why}", flush=True)
    # Run by hand: a path-based contender that was not built is reported.
    for name, argv in list(contenders.items()):
        if argv and os.path.isabs(argv[0]) and not Path(argv[0]).exists():
            SKIPPED[name] = f"binary not built ({argv[0]})"
            contenders.pop(name)

    if only:
        missing = only - set(contenders)
        if missing:
            print(f"== --only names not available (skipped, build failed or unknown): {sorted(missing)}", flush=True)
        for name in list(contenders):
            if name not in only:
                contenders.pop(name)
                NAVIGERA_ENGINE_ARGS.pop(name, None)
    # The failed builds this run was asked to measure get cells that say so.
    failed_builds = [n for n in BUILD_FAILED if not only or n in only]

    # Warm each browser binary once (page cache, font cache, first-run
    # profile work) so the first contender doesn't absorb a cold-start
    # penalty the others never pay (it showed up as an 8 s first rep).
    for bin_path in {chrome_bin, os.environ.get("EDGE_BIN"), os.environ.get("BRAVE_BIN"),
                     os.environ.get("SHELL_BIN")}:
        if bin_path and Path(bin_path).exists():
            try:
                subprocess.run([bin_path, "--headless=new", "--no-sandbox",
                                "--disable-gpu", "--dump-dom", "about:blank"],
                               capture_output=True, timeout=60)
                print(f"warmup: {os.path.basename(bin_path)} ok", flush=True)
            except Exception as e:  # warmup is best-effort
                print(f"warmup: {bin_path} failed: {e}", flush=True)

    # Reps are interleaved: every contender's first rep, then every
    # contender's second in the reverse order, and so on. A runner that
    # drifts during the run (a noisy neighbour, throttling) then shifts every
    # contender alike, instead of whichever ran during the slow minutes.
    def run_stage(key: str, name: str, argv: list[str], tag: str, rep: int) -> list:
        if key in ("session", "memory"):
            return bench_session(name, argv + (["session"] if not is_nv(name) else []),
                                 env, out_dir, [rep], tag, 180, memory=key == "memory")["runs"]
        if key == "eval":
            return bench_eval(name, argv, env, out_dir, tag, 180, [rep])["sessions"]
        if key == "cold":
            return bench_cold(name, argv, env, tag, [rep])["runs"]
        if key == "realworld":
            return bench_realworld(name, argv, env, out_dir, tag, [rep])["runs"]
        return bench_browse(name, argv, env, out_dir, tag, [rep])["runs"]

    def finish(key: str, runs: list) -> dict:
        if key == "eval":
            return {"sessions": runs, "best": min(runs, key=lambda r: r["mean_ms"])}
        if key in ("realworld", "browse"):
            ok_runs = [r for r in runs if r["ok"]]
            return {"runs": runs,
                    "best": min(ok_runs, key=lambda r: r["wall_s"]) if ok_runs else runs[0]}
        if key == "memory":
            # The median of the memory runs' peak sweeps: a ~0.4 s session
            # gets ~6-8 sweeps, so its peak still moves run to run.
            pss = [r["browser_pss_kb"] for r in runs if r.get("browser_pss_kb")]
            return {"runs": runs, "browser_pss_kb": statistics.median(pss) if pss else 0}
        return {"runs": runs, "best": min(runs, key=lambda r: r["wall_s"])}

    stages = [("session", "session", args.reps), ("memory", "session memory", args.mem_reps),
              ("eval", "eval micro", 3),
              ("cold", "cold start", args.cold_reps), ("realworld", "realworld example.com", args.live_reps),
              ("browse", "browse github", args.live_reps)]
    parts: dict[str, dict[str, list]] = {name: {} for name in contenders}
    failed: set[tuple[str, str]] = set()
    for key, label, n in stages:
        if key not in ("session", "memory") and key not in scenarios:
            continue
        for rep in range(n):
            order = list(contenders) if rep % 2 == 0 else list(reversed(list(contenders)))
            print(f"== {label}: rep {rep + 1}/{n}: " + ", ".join(order), flush=True)
            for name in order:
                if name not in contenders or (name, key) in failed:
                    continue
                tag = BROWSER_TAGS.get(name, chrome_tag)
                kill_stray_chrome(chrome_tag)
                if tag != chrome_tag:
                    kill_stray_chrome(tag)
                try:
                    parts[name].setdefault(key, []).extend(
                        run_stage(key, name, contenders[name], tag, rep))
                except Exception as e:
                    # Experimental contenders: a failure is recorded instead
                    # of failing the whole ladder; a failed session drops it.
                    if name not in EXPERIMENTAL:
                        raise
                    if key == "session":
                        print(f"== {name}: SKIPPED (session failed: {e})", flush=True)
                        # Tail of the error: where navigera's own message lands.
                        SKIPPED[name] = " ".join(str(e).split())[-700:]
                        NAVIGERA_ENGINE_ARGS.pop(name, None)
                        contenders.pop(name)
                        parts.pop(name, None)
                        continue
                    NOTES.setdefault(name, []).append(
                        f"{key} failed: {' '.join(str(e).split())[-300:]}")
                    failed.add((name, key))
                    parts[name].pop(key, None)
    results: dict = {}
    for name in contenders:
        entry = {key: finish(key, runs) for key, runs in parts[name].items() if runs}
        # stash shot path for the report
        entry["session"]["best"]["shot"] = str(out_dir / f"shot-{name}-r0.png")
        results[name] = entry

    check_correctness(results, expected)

    agent_results: dict = {}
    if "agent" in scenarios:
        import shutil
        tools: dict[str, list[str]] = {}
        if "nv-serve" in contenders:
            tools["navigera"] = ["--tool", "nv"]
        # `--only` narrows the main contenders; the agent scenario always
        # runs every agent CLI that is installed.
        shell = os.environ.get("SHELL_BIN")
        if "nv-serve" in contenders and shell and Path(shell).exists():
            tools["navigera (headless shell)"] = ["--tool", "nv", "--chrome", shell]
        if "nv-serve" in contenders:
            # The skill's way (known steps in one `batch` call), and two
            # diagnostics kept out of the README: a browser of the session's
            # own instead of the shared one, and the A/B baseline build.
            tools["navigera (batch)"] = ["--tool", "nvb"]
            tools["navigera (own browser)"] = ["--tool", "nv", "--own-browser"]
            if "nv-baseline" in contenders:
                tools["navigera (baseline)"] = ["--tool", "nv", "--navigera",
                                                NAVIGERA_BINARY["nv-baseline"]]
        for label, tool, env_var, binary, hint in [
            ("agent-browser", "ab", "AGENT_BROWSER", "agent-browser", "npm i -g agent-browser"),
            ("playwright-cli", "pw", "PLAYWRIGHT_CLI", "playwright-cli", "npm i -g @playwright/cli"),
            ("Playwright MCP", "pwmcp", "PLAYWRIGHT_MCP", "playwright-mcp", "npm i -g @playwright/mcp"),
            ("Chrome DevTools MCP", "cdmcp", "CHROME_DEVTOOLS_MCP", "chrome-devtools-mcp",
             "npm i -g chrome-devtools-mcp"),
            ("Chrome DevTools MCP --slim", "cdslim", "CHROME_DEVTOOLS_MCP", "chrome-devtools-mcp",
             "npm i -g chrome-devtools-mcp"),
            ("browser-use", "bu", "BROWSER_USE", "browser-use", "pip install 'browser-use[cli]'"),
        ]:
            found = os.environ.get(env_var) or shutil.which(binary)
            if found:
                env[env_var] = found
                tools[label] = ["--tool", tool]
            else:
                SKIPPED[label] = f"not installed ({hint})"
        first = next(iter(results), None)
        base_extract = (normalized_extract(results[first]["session"]["best"]["extract"])
                        if first else None)
        print("== agent-style CLI scenario: " + ", ".join(tools), flush=True)
        agent_results = bench_agent(tools, env, out_dir, chrome_tag, expected, base_extract)

    parallel_results: dict = {}
    if "parallel" in scenarios:
        import shutil
        ptools: dict[str, str] = {}
        if "nv-serve" in contenders:
            ptools["navigera"] = "nv"
            ptools["navigera (own browser)"] = "nv-own"
        for label, tool, env_var, binary in [
            ("agent-browser", "ab", "AGENT_BROWSER", "agent-browser"),
            ("playwright-cli", "pw", "PLAYWRIGHT_CLI", "playwright-cli"),
            ("Playwright MCP", "pwmcp", "PLAYWRIGHT_MCP", "playwright-mcp"),
            ("Chrome DevTools MCP", "cdmcp", "CHROME_DEVTOOLS_MCP", "chrome-devtools-mcp"),
            ("Chrome DevTools MCP --slim", "cdslim", "CHROME_DEVTOOLS_MCP", "chrome-devtools-mcp"),
            ("browser-use", "bu", "BROWSER_USE", "browser-use"),
        ]:
            found = os.environ.get(env_var) or shutil.which(binary)
            if found:
                env[env_var] = found
                ptools[label] = tool
        print("== parallel agents: " + ", ".join(ptools), flush=True)
        parallel_results = bench_parallel(ptools, env, chrome_tag)

    ops_results: dict = {}
    if "ops" in scenarios:
        ops_results, _ = bench_ops(contenders, env, out_dir, chrome_tag, expected, ops_only,
                                   ops_rounds, ops_reps, args.ops_cells)
        for engine, head, base, aa in AB_ARMS:
            verdicts = ab_verdict(ops_results, head, base, aa)
            if not verdicts:
                continue
            AB_VERDICTS[engine] = verdicts
            name = "ab-verdict.json" if engine == "Chrome" else f"ab-verdict-{engine.lower()}.json"
            (out_dir / name).write_text(json.dumps(verdicts, indent=1), encoding="utf-8")
            title = "A/B" if engine == "Chrome" else f"A/B {engine}"
            for v in verdicts:
                if "ab_ms" in v:
                    d, lo, hi = v["ab_ms"]
                    a, alo, ahi = v["aa_ms"]
                    print(f"::notice title={title} {v['op']}::{v['verdict']}: this build - baseline "
                          f"{d:+.2f} ms [{lo:+.2f}, {hi:+.2f}]; A/A {a:+.2f} [{alo:+.2f}, {ahi:+.2f}]; "
                          f"{v['rounds']} rounds", flush=True)
                else:
                    print(f"::notice title={title} {v['op']}::{v['verdict']}", flush=True)

    summary = {
        "contenders": list(contenders),
        "reps": args.reps,
        "results": {
            name: {
                "session_best": {k: v for k, v in r["session"]["best"].items()
                                 if k != "counts"},
                "session_counts": r["session"]["best"]["counts"],
                "session_runs_wall": [round(x["wall_s"], 3) for x in r["session"]["runs"]],
                **({"eval_best": r["eval"]["best"]} if r.get("eval") else {}),
                **({"cold_best": r["cold"]["best"],
                    "cold_runs_wall": [round(x["wall_s"], 3) for x in r["cold"]["runs"]]}
                   if r.get("cold") else {}),
                "correct": r.get("correct", False),
                **({"realworld_best": r["realworld"]["best"],
                    "realworld_runs_wall": [round(x["wall_s"], 3) for x in r["realworld"]["runs"]]}
                   if r.get("realworld") else {}),
                **({"browse_best": r["browse"]["best"],
                    "browse_runs_wall": [round(x["wall_s"], 3) for x in r["browse"]["runs"]]}
                   if r.get("browse") else {}),
            }
            for name, r in results.items()
        },
    }
    with open(out_dir / "results.json", "w", encoding="utf-8") as f:
        json.dump(summary, f, indent=2)

    # Markdown table (also appended to $GITHUB_STEP_SUMMARY by the workflow).
    def env_line(caption: str) -> str:
        try:
            cpu = subprocess.run(
                ["sh", "-c", "grep 'model name' /proc/cpuinfo | head -1 | cut -d: -f2 | xargs"],
                capture_output=True, text=True, timeout=10).stdout.strip()
        except Exception:
            cpu = "unknown"
        try:
            chrome_v = subprocess.run(
                [os.environ.get("CHROME_BIN", "google-chrome"), "--version"],
                capture_output=True, text=True, timeout=10).stdout.strip()
        except Exception:
            chrome_v = "unknown"
        return (f"{caption}**Env:** {cpu or 'unknown'} — {os.cpu_count()} vCPU · "
                f"**Chrome:** {chrome_v}")
    lines = []
    lines.append("## browser-driver ladder")
    lines.append("")
    lines.append(env_line(""))
    lines.append("")
    lines.append("Full scripted session: launch → goto listing → title/count/extract "
                 "evals → fill+click filter → visible-count eval → screenshot → "
                 "new tab → goto detail → title/row-count evals → close. "
                 "Best-of-N wall; driver CPU = the driver process's own "
                 "utime+stime (zombie /proc read, excludes reaped Chrome); "
                 "driver RSS = its own VmHWM; browser CPU/PSS = the browser process "
                 "tree, sampled from /proc (approximate).")
    lines.append("")
    lines.append("| contender | wall (best of {}) | driver CPU (own) | reaped-child CPU† | "
                 "browser CPU* | driver peak RSS | browser PSS* (median) | runs |".format(args.reps))
    lines.append("|---|---|---|---|---|---|---|---|")
    for name in contenders:
        b = results[name]["session"]["best"]
        runs = ",".join(f"{x['wall_s']:.2f}" for x in results[name]["session"]["runs"])
        note = " (experimental, one tab)" if name == "nv-lightpanda" else " (experimental)"
        label = f"`{name}`" + (note if name in EXPERIMENTAL else "")
        if not results[name].get("correct", False):
            label += " ✗ gate"
        lines.append(
            f"| {label} | {b['wall_s']:.2f}s | {b['cpu_s']:.3f}s | "
            f"{b.get('cpu_reaped_s', float('nan')):.2f}s | "
            f"{b['browser_cpu_s']:.2f}s | {b['maxrss_kb'] / 1024:.0f} MB | "
            f"{results[name].get('memory', {}).get('browser_pss_kb', 0) / 1024:.0f} MB | {runs}s |")
    lines.extend(build_failed_rows(failed_builds, 7))
    lines.append("")
    lines.append("\\* browser numbers: whole browser process tree, /proc-sampled every 50 ms (approximate). "
                 "† CPU of descendants the driver itself waited for (its Chrome, "
                 "if it reaps it) — what wait4 used to add into \"driver CPU\".")
    lines.append("")
    lines.append("### warm eval round-trip (200× `() => document.title`, best session)")
    lines.append("")
    lines.append("| contender | mean | p95 |")
    lines.append("|---|---|---|")
    for name in contenders:
        if not results[name].get("eval"):
            continue
        b = results[name]["eval"]["best"]
        lines.append(f"| `{name}` | {b['mean_ms']:.2f} ms | {b['p95_ms']:.2f} ms |")
    if "eval" in scenarios:
        lines.extend(build_failed_rows(failed_builds, 2))
    lines.append("")
    lines.append(f"### cold start: launch → new page → one eval → close (median of {args.cold_reps})")
    lines.append("")
    lines.append("| contender | median | best | worst |")
    lines.append("|---|---|---|---|")
    for name in contenders:
        if not results[name].get("cold"):
            continue
        walls = [x["wall_s"] for x in results[name]["cold"]["runs"]]
        lines.append(f"| `{name}` | {statistics.median(walls):.3f}s | {min(walls):.3f}s | {max(walls):.3f}s |")
    if "cold" in scenarios:
        lines.extend(build_failed_rows(failed_builds, 3))
    lines.append("")
    phase_rows = [(n, results[n]["cold"]["best"].get("phases") or {}) for n in contenders
                  if results[n].get("cold") and (results[n]["cold"]["best"].get("phases"))]
    if phase_rows:
        keys = ["devtools_url", "ws_connect", "browser_up", "first_page", "launch_total", "close"]
        lines.append("### navigera cold-start phases (ms, best run; `NAVIGERA_TIMINGS`)")
        lines.append("")
        lines.append("| contender | " + " | ".join(keys) + " |")
        lines.append("|---|" + "---|" * len(keys))
        for name, ph in phase_rows:
            lines.append(f"| `{name}` | " + " | ".join(
                f"{ph[k]:.1f}" if isinstance(ph.get(k), (int, float)) else "—" for k in keys) + " |")
        lines.append("")
    rw_names = [n for n in contenders if results[n].get("realworld")]
    if rw_names:
        lines.append(f"### real-world: https://example.com goto → title/h1 evals (median of {args.live_reps})")
        lines.append("")
        lines.append("| contender | median | best | passed | title | h1 |")
        lines.append("|---|---|---|---|---|---|")
        for name in rw_names:
            b = results[name]["realworld"]["best"]
            ok = "✓" if b.get("ok") else "✗"
            lines.append(f"| `{name}` | {_live_median(results[name]['realworld'])} | {b['wall_s']:.2f}s | "
                         f"{_passed(results[name]['realworld'])} | {ok} {b.get('title','')} | {(b.get('h1') or '')[:20]} |")
        lines.extend(build_failed_rows(failed_builds, 5))
        lines.append("")
    browse_names = [n for n in contenders if results[n].get("browse")]
    if browse_names:
        lines.append("### real-world browse: github awesome (scroll) + trending (click-through) "
                     f"(median of {args.live_reps})")
        lines.append("")
        lines.append("| contender | median | best | passed | trending top-3 | clicked |")
        lines.append("|---|---|---|---|---|---|")
        for name in browse_names:
            b = results[name]["browse"]["best"]
            ok = "✓" if b.get("ok") else "✗"
            f = b.get("facts") or {}
            top3 = ", ".join(f.get("trending_top3", []) or [])
            clicked = (f.get("trending_clicked_url") or "").replace("https://github.com/", "")
            lines.append(f"| `{name}` | {_live_median(results[name]['browse'])} | {b['wall_s']:.2f}s | "
                         f"{_passed(results[name]['browse'])} | {top3[:60]} | {clicked[:40]} |")
        lines.extend(build_failed_rows(failed_builds, 5))
        lines.append("")
    if agent_results:
        lines.append("### agent tools: one CLI process (or one MCP tools/call) per step, warm session "
                     f"(medians of {AGENT_REPS})")
        lines.append("")
        lines.append("| tool | kind | calls | total wall | start to first page | mean per step after | snapshot | "
                     "snapshot output | 1000-row snapshot | its output | 2nd session start | gate |")
        lines.append("|---|---|---|---|---|---|---|---|---|---|---|---|")
        for name, r in agent_results.items():
            b = r["mid"]
            kind = "MCP" if "MCP" in name else "CLI"
            if not b.get("wall_s"):
                err = next((x.get("error", "") for x in r["runs"] if x.get("error")), "")
                lines.append(f"| `{name}` | {kind} | — | failed | — | — | — | — | — | — | — | ✗ {err[-160:].replace('|', '/')} |")
                continue
            op_ms = {st["op"]: st["ms"] for st in b.get("steps") or []}
            snap_b = op_ms.get("snapshot b")
            warm = op_ms.get("start warm")
            lines.append(f"| `{name}` | {kind} | {b.get('calls') or '—'} | {b['wall_s']:.2f}s | "
                         + (f"{b['first_page_ms']:.0f} ms | {b['step_ms']:.1f} ms | " if b.get("step_ms") else "— | — | ")
                         + f"{op_ms.get('snapshot', 0):.0f} ms | {b['snapshot_bytes'] / 1024:.1f} KB | "
                         + (f"{snap_b:.0f} ms | {(b.get('snapshot_b_bytes') or 0) / 1024:.1f} KB | "
                            if snap_b is not None else "— | — | ")
                         + (f"{warm:.0f} ms | " if warm is not None else "— | ")
                         + f"{'✓' if b['ok'] else '✗'} |")
        lines.append("")
        lines.append("Start to first page: from nothing running to the listing page open. Snapshot output is each "
                     "tool's default (what an agent reads); `--slim` has no snapshot, so its row reads the page's "
                     "text. The 1000-row snapshot and the 2nd session start are extra steps, outside the total. "
                     "`navigera (batch)` puts the known steps in three `batch` calls, so it has no time per step.")
        lines.append("")
    if ops_results:
        # Fixed column order: navigera first, then the baseline A/B build,
        # then the other agent tools.
        ops_order = ["navigera", "navigera (baseline)", AA_LABEL, "agent-browser",
                     "playwright-cli", "Playwright MCP", "Chrome DevTools MCP",
                     "browser-use"]
        ops_cols = [n for n in ops_order if n in ops_results]
        ops_cols += [n for n in ops_results if n not in ops_order]
        rounds = OPS_REST.get("rounds", OPS_ROUNDS)
        per_round = OPS_REST.get("reps_per_round", OPS_REPS_PER_ROUND)
        n_reps = rounds * per_round
        rounds_text = {1: "One round", 2: "Two rounds"}.get(rounds, f"{rounds} rounds")
        lines.append(f"### matched operations: one call per op, warm session (median of {n_reps}, mean beside it)")
        lines.append("")
        lines.append("One CLI process (or one MCP `tools/call`) per op, against a warm "
                     "session, on the same fixture page. `goto` re-navigates to the "
                     "listing as the round's first op after the launch, and `goto-later` "
                     "is the same goto as the round's last op, after every other op "
                     "(the same rest offsets as `goto`); `fill` fills the search box; `click` clicks Search "
                     "(client-side filter, no navigation); `click-first` is the same "
                     "click as the first click on a freshly loaded listing, after the "
                     "tool's own fill (untimed); `click-submit` clicks the "
                     "order form's submit, which a script handles (no navigation); "
                     "`click-large` clicks a button on a large page (~60,000 elements, "
                     "40 open shadow roots; no navigation) after the page was loaded and "
                     "clicked once (untimed), and `click-large-first` is the same click "
                     "as the first action on the freshly loaded page, so a cost that "
                     "grows with the page shows; "
                     "`read-text` reads the heading; `snapshot` is each tool's default "
                     "accessibility output, of the page after its status line changed "
                     "(written untimed before each rep), and `snapshot-first` the same read as the "
                     "first on a freshly loaded listing (goto untimed, a URL of its own each rep, "
                     "so it is never the page the last read read), `snapshot-again` the "
                     "second read of it before any action (goto and first read untimed); "
                     "`click-after-read` is click-submit's click after the tool's own "
                     "snapshot (untimed), an agent's read-then-act, and "
                     "`click-other` a click after a read whose last click was on another "
                     "button (two buttons under one handler on their parent, the same "
                     "listing otherwise); "
                     "`screenshot` writes a PNG at the tool's "
                     "own default viewport (its size in the cell); `screenshot-720` "
                     "is the same capture after the tool's own resize command set "
                     "1280x720 (untimed, undone after); `form-batch` "
                     "fills two fields, clicks submit and reads the status — one call "
                     "for tools with a batch command, four calls otherwise. "
                     "Per-call time includes process start (CLI) or JSON-RPC (MCP) "
                     f"and the daemon hop. {rounds_text} of {per_round} reps: rounds are the outer "
                     "loop and tools the inner loop, with every second round in "
                     "reversed tool order. Each tool runs in its default output "
                     "mode (MCP tools over JSON-RPC, their only interface); no tool "
                     "is switched into a machine mode. A cell is complete only with "
                     f"all {n_reps} reps and no round error; a partial cell is shown as "
                     "`incomplete (n/N)` and left out of the per-op losses below. "
                     "Each rest before a timed call (and each rep of an op without "
                     "one) adds an offset in [0, 1/60 s), one seeded sequence per op "
                     f"that every tool shares (seed {OPS_REST.get('seed')}, offsets in "
                     "publish.json `ops_rest`), so every tool's calls meet the same "
                     "phases of Chrome's 60 Hz frame grid. A screenshot cell adds its "
                     f"one-frame share (reps under {ONE_FRAME_MS:.0f} ms); "
                     "`screenshot-720` ranks by its mean, the other ops by the median.")
        lines.append("")
        lines.append("| op | " + " | ".join(f"`{n}`" for n in ops_cols) + " |")
        lines.append("|---|" + "---|" * len(ops_cols))
        for op in OPS:
            row = [op_name(op)]
            for name in ops_cols:
                cell = ops_results[name]["cells"][op]
                size = (", " + "/".join(cell["png"])) if cell.get("png") else ""
                if cell.get("png_bytes_median") is not None:
                    size += f", {cell['png_bytes_median'] / 1024:.0f} KB"
                if cell.get("not_run"):
                    row.append("not run: " + cell["not_run"])
                elif cell.get("median_ms") is None:
                    row.append("failed")
                elif cell.get("incomplete"):
                    n = cell.get("reps", 0)
                    n_expected = cell.get("expected_reps", 10)
                    row.append(f"incomplete ({n}/{n_expected}) {cell['median_ms']:.1f} ms "
                               f"({cell['calls']} call{'s' if cell['calls'] != 1 else ''}{size})")
                else:
                    n = cell.get("reps", 10)
                    frames = (f", one frame {cell['one_frame']}/{n}" if "one_frame" in cell else "")
                    row.append(f"{cell['median_ms']:.1f} ms, mean {cell['mean_ms']:.1f} ({cell['calls']} call"
                               f"{'s' if cell['calls'] != 1 else ''}"
                               + (f", n={n}" if n != 10 else "") + size + frames + ")")
            lines.append("| " + " | ".join(row) + " |")
        lines.append("")
        lines.append("Firefox API arms use persistent library sessions, not a CLI per op. "
                     "Their JSON-line control-pipe round-trip is included; launch and "
                     "verification reads are not. Form-batch uses four sequential library "
                     "calls in one control request. Playwright Node and Bun use its bundled "
                     "patched Firefox; Puppeteer and WebdriverIO use NAVIGERA_FIREFOX, and Vibium uses its managed Firefox. "
                     f"`{NV_VIBIUM_FIREFOX}` is navigera on that managed Firefox (VIBIUM_FIREFOX). "
                     "Puppeteer disables its extra two-frame bounding-box stability wait "
                     "on these static fixtures; visibility/enabled checks remain. "
                     "These are different interfaces and browser builds, not an engine-only A/B.")
        lines.append("")
        for label in ops_cols:
            info = ops_results[label].get("browser_info") or []
            if info and info[0]:
                lines.append(f"- `{label}`: {info[0].get('browser', 'unknown browser')} "
                             f"({info[0].get('browser_build', '')})")
        lines.append("")
        for label in ops_cols:
            for op, cell in ops_results[label]["cells"].items():
                if cell.get("errors"):
                    lines.append(f"- `{label}` `{op}` failed: "
                                 + "; ".join(dict.fromkeys(cell["errors"])))
        lines.append("")
        lines.extend(ops_loss_lines(ops_results, ops_cols))
        lines.append("")
        lines.extend(ab_verdict_lines(AB_VERDICTS))
        lines.append("Snapshot outputs differ in form (each tool's default tree), so "
                     "that row compares call latency, not equivalent work. The "
                     "browser-use snapshot comes from its documented raw `cdp()` "
                     "route (`Accessibility.getFullAXTree`); it has no built-in "
                     "snapshot command.")
        lines.append("")
    if parallel_results:
        lines.append("### parallel agents: N sessions open at once, each after goto + snapshot "
                     "(PSS of every process the tool started, MB)")
        lines.append("")
        lines.append("| tool | " + " | ".join(f"{n} agent{'s' if n > 1 else ''}" for n in PARALLEL_NS)
                     + " | per extra agent | browser processes at max | up (max N) |")
        lines.append("|---|" + "---|" * (len(PARALLEL_NS) + 3))
        for label, rows in parallel_results.items():
            cells = [f"{r['pss_mb']:.0f}" if "pss_mb" in r else "✗" for r in rows]
            ok = [r for r in rows if "pss_mb" in r]
            per = (f"{(ok[-1]['pss_mb'] - ok[0]['pss_mb']) / (ok[-1]['n'] - ok[0]['n']):.0f}"
                   if len(ok) > 1 else "—")
            lines.append(f"| `{label}` | " + " | ".join(cells) + f" | {per} | "
                         + (f"{ok[-1]['browser_procs']} | {ok[-1]['up_s']:.2f}s |" if ok else "— | — |"))
        lines.append("")
    if NOTES:
        lines.append("### Notes (experimental contenders)")
        lines.append("")
        for name, notes in NOTES.items():
            for note in notes:
                lines.append(f"- `{name}`: {note.replace('|', '/')}")
        lines.append("")
    if BUILD_FAILED:
        lines.append("### Build failed (not measured, no version reported)")
        lines.append("")
        for name, reason in BUILD_FAILED.items():
            lines.append(f"- `{name}`: {reason.replace('|', '/')}")
        lines.append("")
    if SKIPPED:
        lines.append("### Skipped")
        lines.append("")
        for name, reason in SKIPPED.items():
            lines.append(f"- `{name}`: {reason.replace('|', '/')}")
        lines.append("")
    (out_dir / "table.md").write_text("\n".join(lines) + "\n", encoding="utf-8")
    versions = collect_versions(build_records)
    write_publish_json(out_dir, results, contenders, args.reps, env_line(""), agent_results, versions,
                       parallel_results, ops_results, args.mem_reps)
    print("\n".join(lines), flush=True)

    server.shutdown()
    return 0


if __name__ == "__main__":
    sys.exit(main())
