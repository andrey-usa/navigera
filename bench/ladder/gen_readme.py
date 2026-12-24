"""Write the benchmark docs from a ladder publish.json.

Usage: gen_readme.py README.md publish.json ["what the nv-baseline A/B changed"]
                     [--run ID] [--baseline NAME] [--page PATH [--losses PATH] [--ops PATH]]
                     [--browsers PATH]

Numbers in the docs come from a run's publish.json, never retyped. Every
generated page opens with a link to the run (all its tables are that run's):
ID from --run, else the run_id the ladder recorded in publish.json.

With --page (docs/benchmarks.md), every table goes to that page, and the
measures where another tool beat navigera in the run to a section closing
it, or to the page --losses names (docs/losses.md), and the matched-operations
table to the page --ops names (docs/operations.md: the results page stays
under the site's 1,500 words); README.md's `## Benchmarks` gets the headline: one table of
the main drivers, the agent tools' time to a first page and per step, the same list of
losses, and a link to the page. Without it, every table goes to README.md
(how runs before the docs site were written).

--browsers names the page (docs/navigera.md) where Lightpanda and Moli each
have a section: the sentence there that opens "In the benchmark session" gets
that browser's own figures, with no other browser's beside them."""
import json
import os
import re
import statistics
import sys
import textwrap

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from agent_steps import first_page_ms, step_ms  # noqa: E402  (same directory)

args = sys.argv[1:]
opts = {}
for flag in ("--run", "--baseline", "--page", "--losses", "--ops", "--browsers"):
    if flag in args:
        i = args.index(flag)
        opts[flag] = args[i + 1]
        del args[i:i + 2]
run_arg, page_path, losses_path, ops_path = opts.get("--run"), opts.get("--page"), opts.get("--losses"), opts.get("--ops")
browsers_path = opts.get("--browsers")
readme_path, pub_path = args[0], args[1]
change_note = args[2].strip() if len(args) > 2 else ""
doc = json.load(open(pub_path))
# --baseline names the A/B's other build where the run did not record its
# commit (its version line then says the release it came after).
if opts.get("--baseline"):
    doc.setdefault("versions", {})["nv-baseline"] = opts["--baseline"]
run_id = run_arg or doc.get("run_id")
if not run_id:
    sys.exit("publish.json records no run_id: pass --run <id> so each table can link its run")
numbers = (f"Numbers: [bench run {run_id}]"
           f"(https://github.com/andrey-usa/navigera/actions/runs/{run_id})")
all_rows = doc["contenders"]
baseline = next((r for r in all_rows if r["name"] == "nv-baseline"), None)
ws = next((r for r in all_rows if r["name"] == "nv-ws"), None)
# A/B rows (same build over another transport, the previous build) get a
# sentence each, not a row in the ranking.
rows = [r for r in all_rows if r["name"] not in ("nv-baseline", "nv-ws")]
versions = doc.get("versions") or {}


def ver(key, fallback):
    """A contender's version as the run recorded it (older runs: none)."""
    return versions.get(key, fallback).lstrip("v")


NAMES = {
    "nv-serve": "`nv-serve` (this repo on Chrome)",
    "nv-shell": "`nv-shell` (this repo on chrome-headless-shell)",
    "gorod": f"`gorod` (go-rod {ver('go-rod', '0.116.2')}, Go)",
    "gorod-shell": f"`gorod-shell` (go-rod {ver('go-rod', '0.116.2')}, Go, on chrome-headless-shell)",
    "chromedp": f"`chromedp` {ver('chromedp', '0.19.1')} (Go)",
    "chromiumoxide": f"`chromiumoxide` {ver('chromiumoxide', '0.7')} (Rust)",
    "chromey": f"`chromey` {ver('chromey', '2.x')} (Rust, maintained chromiumoxide fork)",
    "playwright-bun": f"`playwright-core` {ver('playwright-core', '')} (Bun {ver('bun', '')})".replace("  ", " ").replace("(Bun )", "(Bun)"),
    "puppeteer": f"`puppeteer-core` {ver('puppeteer-core', '')} (Node)".replace("  ", " "),
    "playwright": f"`playwright-core` {ver('playwright-core', '')} (Node)".replace("  ", " "),
}


def cpu(v):
    return "<10 ms" if v < 0.005 else (f"{v * 1000:.0f} ms" if v < 0.1 else f"{v:.2f} s")


# The tables rank tools, each group on one browser. Browsers are built for
# different work, so navigera's rows on another browser are measured and
# named, and no page sets one browser's numbers beside another's.
OTHER_BROWSERS = {"nv-brave": "Brave", "nv-edge": "Edge", "nv-lightpanda": "Lightpanda", "nv-moli": "Moli"}
# Measured, not named: its end-to-end tests do not all pass yet.
UNPUBLISHED = {"nv-obscura"}
chrome = sorted([r for r in rows if r["name"] not in OTHER_BROWSERS and r["name"] not in UNPUBLISHED],
                key=lambda r: r["session"]["wall_s"])
# Rows on chrome-headless-shell: compared with each other, not with Chrome.
SHELL_ROWS = ("nv-shell", "gorod-shell")
on_chrome = [r for r in chrome if r["name"] not in SHELL_ROWS]
on_shell = [r for r in chrome if r["name"] in SHELL_ROWS]
elsewhere = sorted(OTHER_BROWSERS[r["name"]] for r in rows if r["name"] in OTHER_BROWSERS)
best = lambda key, rs: min(rs, key=key)


def mid(stage):
    """The wall that ranks a cold or live-site row: its median (runs from
    before medians were recorded: the best run)."""
    m = (stage or {}).get("median_wall_s")
    return m if m is not None else (stage or {}).get("wall_s")


def reps_of(key, fallback):
    return max((len(r[key].get("runs_wall_s") or []) for r in rows if r.get(key)), default=0) or fallback


cold_reps = reps_of("cold", 5)


if doc.get("mem_reps"):
    mem_method = (
        f"Browser memory is the whole process tree in {doc['mem_reps']} more runs of the\n"
        "session, apart from the timed ones: every browser process's PSS (shared pages\n"
        f"split, so each counts once) read together every {doc.get('pss_ms', 50)} ms; the median of\n"
        "the runs' peaks. (Readings taken at different moments and summed, as before,\n"
        "can count shared pages twice when the browser starts a process, and miss short peaks.)")
else:
    mem_method = (
        "Browser memory is the whole process tree, sampled as summed PSS every\n"
        f"{doc.get('pss_ms', 250)} ms (shared pages counted once); the median of the reps' peaks.")


def mem(v):
    # 0 = the run ended between PSS samples (fixed in the ladder since).
    return f"{v:.0f} MB" if v else "n/a"


def b(text, cond):
    return f"**{text}**" if cond else text


def med(stage):
    """' (median)' when the run recorded one."""
    m = (stage or {}).get("median_wall_s")
    return f" ({m:.2f})" if m is not None else ""


def best_of(stage):
    """' (best)' after a median."""
    w = (stage or {}).get("wall_s")
    return f" ({w:.2f})" if w is not None else ""


def png_kb(cell, sep=""):
    """A screenshot cell's median PNG file size, `sep` + "49 KB"; "" without one."""
    b = cell.get("png_bytes_median")
    return f"{sep}{b / 1024:.0f} KB" if b is not None else ""


# Captures answer on Chrome's frame grid (one frame or two by the request's
# moment; the bench spreads the moments evenly), so ten reps split between
# two modes and their median jumps: these ops rank by the mean. Runs from
# before means were recorded rank by the median.
MEAN_RANKED = ("screenshot-720",)
# The ops in table order; goto and goto-later are one call at two places
# in a round, named apart (publish.json's op_labels, else these).
OP_NAMES = ("goto", "fill", "click", "click-submit", "read-text", "snapshot",
            "screenshot", "screenshot-720", "form-batch", "click-first", "snapshot-first",
            "snapshot-again", "click-after-read", "click-other", "click-large",
            "click-large-first", "goto-later")
OP_LABELS = doc.get("op_labels") or {"goto": "first after launch",
                                     "goto-later": "later in the session"}


def op_name(op, code=True):
    """An op as the pages name it, with its OP_LABELS note if any."""
    name = f"`{op}`" if code else op
    return f"{name} ({OP_LABELS[op]})" if op in OP_LABELS else name



def calls_note(cell):
    """", 4 calls" for an op that took more than one call; "" for one."""
    n = cell.get("calls", 1)
    return f", {n} calls" if n != 1 else ""


def paren(note):
    """' (a, b)' from ', a, b'; "" when empty."""
    return f" ({note[2:]})" if note else ""


def png_note(cell):
    """' (49 KB PNG)' after a loss line's time; "" without a size."""
    return f" ({png_kb(cell)} PNG)" if png_kb(cell) else ""


def ladder_table(rs):
    """One group's rows, the best of the group in each column in bold."""
    fast_wall = min(r["session"]["wall_s"] for r in rs)
    fast_eval = min((r["eval"]["mean_ms"] for r in rs if r.get("eval")), default=None)
    fast_cold = min((mid(r["cold"]) for r in rs if r.get("cold")), default=None)
    low_rss = min(r["session"]["driver_rss_mb"] for r in rs)
    out = [
        f"| contender | session wall, best (median) of {doc['reps']} | warm eval mean (200×) | cold start, median (best) of {cold_reps} | driver CPU (own) | driver peak RSS (own) | browser memory (PSS) |",
        "|---|---|---|---|---|---|---|",
    ]
    for r in rs:
        s = r["session"]
        ev = r.get("eval", {}).get("mean_ms")
        cold = mid(r.get("cold"))
        out.append(
            f"| {NAMES.get(r['name'], r['name'])} | {b(f'{s['wall_s']:.2f}s', s['wall_s'] == fast_wall)}{med(s)} | "
            f"{b(f'{ev:.2f} ms', ev == fast_eval) if ev is not None else '—'} | "
            f"{b(f'{cold:.2f}s', cold == fast_cold) + best_of(r.get('cold')) if cold is not None else '—'} | "
            f"{b(cpu(s['driver_cpu_s']), s['driver_cpu_s'] < 0.05)} | "
            f"{b(f'{s['driver_rss_mb']:.0f} MB', round(s['driver_rss_mb']) == round(low_rss))} | "
            f"{mem(s['browser_pss_mb'])} |")
    return out


lines = [
    "## Benchmarks",
    "",
    numbers + ".",
    "",
    "Same scripted session (launch → goto listing → title/count/extract evals →",
    "fill+click filter → visible-count eval → screenshot → new tab → goto detail →",
    "title/row-count evals → close) driven against the same headless browser by",
    "each driver. Fixtures are deterministic and local (500-card listing,",
    "1000-row detail). navigera is the static Linux binary the releases ship.",
    "Reps are interleaved across contenders.",
    "",
    *ladder_table(on_chrome),
]
date = doc["generated_utc"][:10]
# Runs from before the image was recorded ran on the moving label.
runner = doc.get("runner") or "ubuntu-latest"
env = doc["env"].replace("**", "").replace("Env: ", "").replace("Chrome: Google Chrome ", "Chrome ")
lines += [
    "",
    # No link to the run: the ladder may run in a fork or a private mirror,
    # where the link would not resolve for readers.
    f"Measured {date} on GitHub-hosted `{runner}` ({env}).",
    "Every driver produced byte-identical extracted data and counts (the",
    "correctness gate). Session wall is the best of N, the median in brackets;",
    "cold start and the live-site rows rank by the median, the best run in brackets.",
    "The ladder reruns weekly ([`bench.yml`](https://github.com/andrey-usa/navigera/blob/master/.github/workflows/bench.yml)) against",
    "the latest contender releases; runners vary, so compare rows within one run.",
    "",
    "**How driver CPU/RSS are measured.** Each driver's *own* `utime+stime`,",
    "read from its zombie's `/proc/<pid>/stat` before reaping (`waitid` with",
    "`WNOWAIT`), and its own VmHWM; the kernel's 10 ms ticks make anything under",
    "~50 ms a tie (`wait4` would add in every reaped child, the artifact earlier",
    "versions of this table reported). " + mem_method,
    "",
]
# A contender whose build failed in this run has no row: say so, not nothing.
if doc.get("build_failed"):
    lines += ["Not measured in this run: " + ", ".join(
        f"`{n}` ({why})" for n, why in doc["build_failed"].items()) + ".", ""]
nv_best = next(r for r in chrome if r["name"].startswith("nv-"))
serve_row = next((r for r in chrome if r["name"] == "nv-serve"), None)
other = next((r for r in chrome if not r["name"].startswith("nv-") and r["name"] not in SHELL_ROWS), None)
gorod_shell = next((r for r in chrome if r["name"] == "gorod-shell"), None)
rank = chrome.index(nv_best) + 1
lines += [
    "**Reading the table**: every driver runs the same Google Chrome"
    + (f"; on it, nv-serve ({serve_row['session']['wall_s']:.2f}s) is "
       + ("ahead of" if serve_row["session"]["wall_s"] < other["session"]["wall_s"] else "behind")
       + f" the fastest other driver, {other['name']} ({other['session']['wall_s']:.2f}s)"
       if serve_row and other else "")
    + ".",
    "",
]
if on_shell:
    lines += [
        "On chrome-headless-shell, the same session" + (", two tools:" if len(on_shell) == 2 else ":"),
        "",
        *ladder_table(on_shell),
        "",
    ]
rw = [r for r in on_chrome if r.get("realworld")]
br = [r for r in on_chrome if r.get("browse")]
rw_shell = [r for r in on_shell if r.get("realworld") and r.get("browse")]
if rw and br:
    rw_ok = sum(1 for r in rw if r["realworld"]["ok"])
    br_ok = sum(1 for r in br if r["browse"]["ok"])
    live_reps = reps_of("realworld", 3)
    live_how = "median" if any(r["realworld"].get("median_wall_s") is not None for r in rw) else "best"

    def live(rs, key):
        ranked = sorted((r for r in rs if mid(r[key]) is not None), key=lambda r: mid(r[key]))
        return ", ".join(f"{r['name']} {mid(r[key]):.2f}s" for r in ranked)
    lines += [
        f"### Real-world (public internet, {live_how} of {live_reps}, same run)",
        "",
        f"example.com goto → title check: {rw_ok} of {len(rw)} pass; " + live(rw, "realworld") + ".",
        "",
        f"GitHub browse (awesome-list scroll + trending click-through): {br_ok} of {len(br)} pass; "
        + live(br, "browse") + ".",
        "navigera's click returns once the new page has settled; the other drivers'",
        "clicks return at once and they then poll the URL, so the browse rows do not",
        "time the same readiness. The example.com check is the title; h1 is read, not checked.",
        *(["On chrome-headless-shell: example.com " + live(rw_shell, "realworld")
           + "; GitHub browse " + live(rw_shell, "browse") + "."] if rw_shell else []),
        "Live pages change between runs, so these are informational, not part of the",
        "correctness gate.",
        "",
    ]
serve = next((r for r in rows if r["name"] == "nv-serve"), None)
shell = next((r for r in rows if r["name"] == "nv-shell"), None)
if ws and serve and ws.get("cold") and serve.get("cold"):
    spread = serve["session"].get("runs_wall_s") or []
    lines += [
        "**CDP transport A/B** (same build and run): `--remote-debugging-pipe` (default on Linux/macOS)",
        f"vs a DevTools WebSocket port: cold start {mid(serve['cold']):.2f}s vs {mid(ws['cold']):.2f}s (medians),",
        f"session {serve['session']['wall_s']:.2f}s vs {ws['session']['wall_s']:.2f}s"
        + (". No speed difference"
           if abs(serve['session']['wall_s'] / ws['session']['wall_s'] - 1) < 0.05
           else (f", within run-to-run noise (the pipe's {len(spread)} sessions took "
                 f"{min(spread):.2f}–{max(spread):.2f}s)" if spread else ", within run-to-run noise"))
        + ": the WebSocket handshake itself is ~10 ms. The pipe is the default for two other reasons:",
        "it opens no TCP port that another local process could attach to, and Chrome exits when",
        "navigera dies (EOF on its command pipe), so a killed agent leaks no browser",
        "(`tests/edge_cases.rs`; on Windows, which has no pipe transport here, a",
        "kill-on-close job object gives the same guarantee).",
        "",
    ]
if baseline and serve:
    def pct(new, old):
        return f"{100 * (new / old - 1):+.0f}%"
    ev_old = (baseline.get("eval") or {}).get("mean_ms")
    ev_new = (serve.get("eval") or {}).get("mean_ms")
    lines += [
        f"**This build vs {versions.get('nv-baseline', 'the previous one')}, same machine and run** (`nv-baseline`,",
        "built the same way by the ladder's `baseline_ref` A/B):",
        f"session {baseline['session']['wall_s']:.2f}s → {serve['session']['wall_s']:.2f}s "
        f"({pct(serve['session']['wall_s'], baseline['session']['wall_s'])}), "
        f"cold start {mid(baseline['cold']):.2f}s → {mid(serve['cold']):.2f}s median "
        f"({pct(mid(serve['cold']), mid(baseline['cold']))}), "
        + (f"warm eval {ev_old:.2f} ms → {ev_new:.2f} ms ({pct(ev_new, ev_old)}), " if ev_old and ev_new else "")
        + f"browser CPU per session {baseline['session']['browser_cpu_s']:.2f}s → "
        f"{serve['session']['browser_cpu_s']:.2f}s." + (f" {change_note}" if change_note else ""),
        "",
    ]
    ph = (serve.get("cold") or {}).get("phases_ms") or {}
    if ph:
        lines += [
            "Where navigera's cold start goes (`NAVIGERA_TIMINGS`, best run): browser up",
            f"{ph.get('browser_up', 0):.0f} ms, first page {ph.get('first_page', 0):.0f} ms, "
            f"close {ph.get('close', 0):.0f} ms.",
            "",
        ]
label = {
    "navigera": "`navigera` (this repo)",
    "navigera (batch)": "`navigera`, known steps in `batch`",
    "navigera (headless shell)": "`navigera` on chrome-headless-shell",
    "agent-browser": f"`agent-browser` {ver('agent-browser', '')} (Vercel Labs, Rust)".replace("  ", " "),
    "playwright-cli": f"`playwright-cli` {ver('@playwright/cli', '')} (Microsoft)".replace("  ", " "),
    "Playwright MCP": f"Playwright MCP {ver('@playwright/mcp', '')} (Microsoft)".replace("  ", " "),
    "Chrome DevTools MCP": f"Chrome DevTools MCP {ver('chrome-devtools-mcp', '')} (Google)".replace("  ", " "),
    "Chrome DevTools MCP --slim": f"Chrome DevTools MCP {ver('chrome-devtools-mcp', '')} `--slim` (Google)".replace("  ", " "),
    "browser-use": f"`browser-use` {ver('browser-use', '')}".replace("  ", " "),
}
# Diagnostic agent rows (the A/B baseline build, a browser of its own) stay
# out of the README, and so does the row on another browser build.
agent = [a for a in doc.get("agent_cli") or []
         if a["name"] not in ("navigera (baseline)", "navigera (own browser)", "navigera (headless shell)")]

def first_of(a):
    """An agent tool's start to first page, ms: the run's own median, or for
    runs from before it was published, from the session's steps."""
    return a.get("first_page_ms") or first_page_ms(a.get("steps"))


def step_of(a):
    """Its mean time per step after that, ms, found the same way."""
    return a.get("step_ms") or step_ms(a.get("steps"))


# Runs from before `agent_reps` published each tool's best session of three.
agent_of = f"medians of {doc['agent_reps']}" if doc.get("agent_reps") else "best of 3"
if agent:
    lines += [
        f"### Agent tools (scripted, warm session, {agent_of})",
        "",
        "The same canonical session plus one page snapshot, driven as an agent's",
        "tool calls: CLI tools run one process per step, MCP servers get one",
        "`tools/call` per step over a persistent connection.",
        "Tools start their browser in different calls, so its start is a column of",
        "its own: from nothing running to the first page open. `per step` is the mean",
        "of the eleven steps after that, the same ones for every tool.",
        "Snapshot sizes are each tool's default output, what the agent reads.",
        "Outside the session's total, each tool also snapshots the 1000-row page,",
        "and navigera starts a second agent's session while the first one's browser",
        "is up.",
        "",
        "| tool | kind | calls | total wall | start to first page | per step | snapshot | its size | 1000-row snapshot | its size | 2nd session start | gate |",
        "|---|---|---|---|---|---|---|---|---|---|---|---|",
    ]
    for a in agent:
        kind = "MCP" if "MCP" in a["name"] else "CLI"
        if not a.get("wall_s"):
            lines.append(f"| {label.get(a['name'], a['name'])} | {kind} | — | failed | — | — | — | — | — | — | — | ✗ |")
            continue
        steps = {s_['op']: s_['ms'] for s_ in a.get("steps") or []}
        big = steps.get("snapshot b")
        warm = steps.get("start warm")
        first, step = first_of(a), step_of(a)
        lines.append(
            f"| {label.get(a['name'], a['name'])} | {kind} | {a.get('calls') or '—'} | {a['wall_s']:.2f}s | "
            + (f"{first:.0f} ms | {step:.0f} ms | " if step else "— | — | ")
            + f"{steps.get('snapshot', 0):.0f} ms | {a['snapshot_bytes'] / 1024:.0f} KB | "
            + (f"{big:.0f} ms | {(a.get('snapshot_b_bytes') or 0) / 1024:.0f} KB | " if big is not None else "— | — | ")
            + (f"{warm:.0f} ms | " if warm is not None else "— | ")
            + f"{'✓' if a['ok'] else '✗'} |")
    lines += [
        "",
        "A step's time includes process start (CLI) or JSON-RPC (MCP), the hop to",
        "the daemon, and the CDP work. Playwright's tool backend, shared by",
        "playwright-cli and Playwright MCP, waits a fixed 500 ms after every action;",
        "playwright-cli also starts a Node process per step. `batch` saves calls, an",
        "agent's turns, not time; its calls hold several steps each, so it has no",
        "time per step.",
        "",
    ]
    names = {a["name"] for a in agent}
    if "Chrome DevTools MCP --slim" in names:
        lines += [
            "`--slim` has three tools (navigate, evaluate, screenshot): it fills and clicks",
            "by script, not with real mouse and keyboard events, opens the second page in",
            "the same tab, and its `snapshot` is the page's text, with nothing to act on.",
            "",
        ]
    if "browser-use" in names:
        lines += [
            "browser-use attaches to a running Chrome, so its start is the bench launching",
            "one; each step is a Python cell, and its snapshot is the accessibility tree",
            "printed through its `cdp()` route, as it has no snapshot command.",
            "",
        ]
ops = doc.get("ops") or []
if ops:
    ops_order = ["navigera", "navigera (baseline)", "navigera (A/A)", "agent-browser",
                 "playwright-cli", "Playwright MCP", "Chrome DevTools MCP",
                 "browser-use"]
    ops_cols = [o for o in ops if o["name"] in ops_order]
    ops_cols.sort(key=lambda o: ops_order.index(o["name"]))
    ops_cols += [o for o in ops if o["name"] not in ops_order]
    op_names = OP_NAMES
    ops_label = {**label,
                 "navigera (baseline)": "`navigera` (baseline build)",
                 "navigera (A/A)": "`navigera` (this build again)",
                 "navigera Firefox (baseline)": "`navigera` on Firefox (baseline build)",
                 "navigera Firefox (A/A)": "`navigera` on Firefox (this build again)",
                 "browser-use": f"`browser-use` {ver('browser-use', '')} (exec model)".replace("  ", " ")}
    rest = doc.get("ops_rest")
    ops_lines = [
        "### Matched operations (one call per op, warm session, median of 10)",
        "",
        numbers + ".",
        "",
        "One CLI process (or one MCP `tools/call`) per op, against a warm session,",
        "on the same fixture page. `goto` re-navigates to the listing as the round's",
        "first op after the launch, and `goto-later` is the same goto as the round's",
        "last op, after every other op (the same rest offsets); `fill` fills the search box; `click` clicks Search (client-side filter, no navigation);",
        "`click-first` is the same click as the first click on a freshly loaded listing,",
        "after the tool's own fill (untimed);",
        "`click-submit` clicks the order form's submit, which a script handles (no",
        "navigation); `click-large` clicks a button on a large page (~60,000 elements,",
        "40 open shadow roots; no navigation) that was loaded and clicked once before",
        "(untimed), and `click-large-first` is the same click as the first action on the",
        "freshly loaded page: a cost that grows with the page shows there;",
        "`read-text` reads the heading; `snapshot` is each tool's default",
        "accessibility output, of the page after its status line changed (written",
        "untimed before each rep), and `snapshot-first` the same read as the first on a",
        "freshly loaded listing (goto untimed, a URL of its own each rep, so it is never",
        "the page the last read read), `snapshot-again` the second read of it",
        "before any action (goto and first read untimed); `click-after-read` is",
        "click-submit's click after the tool's own snapshot (untimed), an agent's",
        "read-then-act, and `click-other` a click after a read whose last click was on",
        "another button (two buttons under one handler on their parent, the same listing",
        "otherwise);",
        "`screenshot` writes a PNG at the tool's own default",
        "viewport (the PNG's size in the cell); `screenshot-720` is the same capture after",
        "the tool's own resize command set a 1280x720 viewport (untimed, undone after), so",
        "every tool captures the same pixels; `form-batch` fills two fields,",
        "clicks submit and reads the status — one call for tools with a batch command,",
        "four calls otherwise. Two rounds of 5 reps: rounds are the outer loop and tools",
        "the inner loop, with the second round in reversed tool order. Each tool runs in",
        "its default output mode (MCP tools over JSON-RPC, their only interface); no tool",
        "is switched into a machine mode. A cell is complete only with all 10 reps and no",
        "round error; a partial cell is shown as `incomplete (n/N)` and left out of the",
        "per-op losses, which rank `screenshot-720`, not the default-viewport row.",
        "",
    ] + ([
        "Each cell gives the median of the 10 reps (the mean too where it ranks; every",
        "rep's time is in publish.json) and its calls where there were more than one. Chrome answers a",
        "capture on its 60 Hz frame grid, in one frame (~17 ms) or two (~31 ms) by the",
        "moment the request lands, so each rest before a timed call is lengthened by an",
        "offset in [0, 1/60 s), one seeded sequence that every tool shares",
        f"(seed {rest['seed']}, in publish.json): every tool meets the same moments. A",
        "screenshot cell adds its one-frame share (reps under 24 ms), and `screenshot-720`",
        "is ranked by its mean, the time expected over the frame grid; the other ops by",
        "the median.",
        "",
    ] if rest else [])
    # A table per browser: the tools on Chrome, then the tools on Firefox.
    groups = [("On Chrome", [o for o in ops_cols if "Firefox" not in o["name"]]),
              ("On Firefox", [o for o in ops_cols if "Firefox" in o["name"]])]
    for title, cols in groups:
        if not cols:
            continue
        ops_lines += [
            f"{title}:",
            "",
            "| op | " + " | ".join(ops_label.get(o["name"], o["name"]) for o in cols) + " |",
            "|---|" + "---|" * len(cols),
        ]
        for op in op_names:
            # A run from before an op existed has no row for it.
            if not any(op in (o.get("cells") or {}) for o in cols):
                continue
            row = [op_name(op)]
            for o in cols:
                cell = (o.get("cells") or {}).get(op) or {}
                size = (", " + "/".join(cell["png"])) if cell.get("png") else ""
                size += png_kb(cell, ", ")
                if cell.get("not_run"):
                    row.append("not run: " + cell["not_run"])
                elif cell.get("median_ms") is None:
                    row.append("failed")
                elif cell.get("incomplete"):
                    n = cell.get("reps", 0)
                    n_expected = cell.get("expected_reps", 10)
                    row.append(f"incomplete ({n}/{n_expected}) {cell['median_ms']:.1f} ms"
                               + paren(calls_note(cell) + size))
                else:
                    # The mean only where it ranks the op; one-frame shares
                    # only on the captures: the page stays under the site's
                    # word limit, and publish.json keeps the rest.
                    mean = (f", mean {cell['mean_ms']:.1f}"
                            if op in MEAN_RANKED and cell.get("mean_ms") is not None else "")
                    frames = (f", one frame {cell['one_frame']}/{cell.get('reps', 10)}"
                              if "one_frame" in cell else "")
                    row.append(f"{cell['median_ms']:.1f} ms{mean}" + paren(calls_note(cell) + size + frames))
            ops_lines.append("| " + " | ".join(row) + " |")
        ops_lines.append("")
    ops_lines.pop()
    if any(png_kb(c) for o in ops_cols for c in (o.get("cells") or {}).values()):
        ops_lines += [
            "",
            "The KB in a screenshot cell is the median PNG file size over its reps (1 KB =",
            "1,024 bytes): a tool may trade bytes for time, a faster encoding writing a larger file.",
        ]
    ops_lines += [
        "",
        "Firefox API arms use persistent library sessions, with the JSON-line control pipe",
        "included in wall time. They are not CLI-per-op timings. Playwright Node/Bun use",
        "its bundled patched Firefox; Puppeteer/WebdriverIO use the runner Firefox;",
        "Vibium uses its managed Firefox. Browser builds are recorded in publish.json.",
        "Puppeteer disables its extra bounding-box stability wait on static fixtures;",
        "visibility/enabled checks remain. API form-batch has four calls in one request.",
        "",
        "Snapshot outputs differ in form (each tool's default tree), so that row compares",
        "call latency, not equivalent work. The browser-use snapshot comes from its",
        "documented raw `cdp()` route; it has no built-in snapshot command. Per-call time",
        "includes process start (CLI) or JSON-RPC (MCP) and the daemon hop. An `incomplete",
        "(n/N)` cell has only n of the 10 expected reps; its median is partial evidence.",
        "",
        "On Firefox navigera's `snapshot` trails Vibium's (12.9 against 9.2 ms; first on a",
        "page 23.6 against 12.1). navigera reads the page with a script in the page, and",
        "Firefox warms that script anew in each document: its first read of a page costs",
        "6-8 ms more there, while Vibium's own reader pays about 3 (CI run 48404796789).",
        "Defining navigera's reader as the page loads did not shorten it (run 48570589999).",
        "The rest of the gap is navigera's own work on the tree, outside the page.",
        "",
    ]
    if ops_path:
        # Its own page: the heading becomes the title, and the results page
        # points at it (the site holds every page under 1,500 words).
        ops_page = ["# " + ops_lines[0][4:]] + ops_lines[1:]
        open(ops_path, "w").write("\n".join(ops_page))
        lines += [
            "Per op: [Matched operations](https://navigera.dev/benchmarks/operations.html).",
            "",
        ]
    else:
        lines += ops_lines
par = doc.get("parallel") or []
if par:
    ns = [r_["n"] for r_ in par[0]["runs"]]
    plabel = {**label, "navigera": "`navigera` (sessions share one browser)",
              "navigera (own browser)": "`navigera --own-browser` (a browser each)"}
    lines += [
        "### Parallel agents (memory, same run)",
        "",
        "N agents, each with a session of its own, all open at once on the listing",
        "after a snapshot. Memory is every process the tool started (browsers,",
        "daemons, servers), summed as PSS.",
        "",
        "| tool | " + " | ".join(f"{n} agent{'s' if n > 1 else ''}" for n in ns) + " | per extra agent |",
        "|---|" + "---|" * (len(ns) + 1),
    ]
    if any(p_["name"] == "browser-use" for p_ in par):
        lines[-3:-3] = ["browser-use's agents share one Chrome and its cookies, a tab each; navigera's",
                        "share one Chrome with cookies of their own; the others start one each."]
    for p_ in par:
        ok = [r_ for r_ in p_["runs"] if "pss_mb" in r_]
        cells = [f"{r_['pss_mb']:.0f} MB" if "pss_mb" in r_ else "failed" for r_ in p_["runs"]]
        per = (f"{(ok[-1]['pss_mb'] - ok[0]['pss_mb']) / (ok[-1]['n'] - ok[0]['n']):.0f} MB"
               if len(ok) > 1 else "—")
        lines.append(f"| {plabel.get(p_['name'], p_['name'])} | " + " | ".join(cells) + f" | {per} |")
    lines.append("")
if elsewhere:
    named = ", ".join(elsewhere[:-1]) + " and " + elsewhere[-1] if len(elsewhere) > 1 else elsewhere[0]
    lines += [
        "### Other browsers",
        "",
        f"The same run also drives navigera in {named}. Browsers are built for",
        "different work, so this page compares tools and not browsers. The numbers for",
        "each browser are in the run's `publish.json`.",
        "",
    ]


def short(r):
    """A driver's name for the headline: the tool, its version, and what runs it."""
    fixed = {"nv-serve": "navigera (Chrome)", "nv-shell": "navigera (chrome-headless-shell)",
             "gorod": f"go-rod {ver('go-rod', '')} (Go)",
             "gorod-shell": f"go-rod {ver('go-rod', '')} (Go, chrome-headless-shell)", "chromey": f"chromey {ver('chromey', '')} (Rust)"}
    return fixed.get(r["name"]) or NAMES.get(r["name"], r["name"]).replace("`", "")


def tool(a):
    """An agent tool's name and version, without who makes it."""
    return re.sub(r" \(.*\)$", "", label.get(a["name"], a["name"])).replace("`", "")


# A difference within 2% is a tie, not a loss: about what one run varies by.
TIE = 0.02
# What another tool did better than navigera in this run, measure by measure:
# navigera on Chrome against every other driver on the same Chrome, and
# navigera against every other agent tool. Lower is better for each.
losses = []
others = [r for r in chrome if not r["name"].startswith("nv-") and r["name"] not in SHELL_ROWS]
measures = []
if serve:
    measures = [
        ("session wall", lambda r: r["session"]["wall_s"], lambda v: f"{v:.2f} s"),
        ("cold start (median)", lambda r: mid(r.get("cold")), lambda v: f"{v:.2f} s"),
        ("warm eval", lambda r: (r.get("eval") or {}).get("mean_ms"), lambda v: f"{v:.2f} ms"),
        ("the driver's own memory", lambda r: r["session"]["driver_rss_mb"], lambda v: f"{v:.0f} MB"),
        ("browser memory", lambda r: r["session"]["browser_pss_mb"] or None, lambda v: f"{v:.0f} MB"),
    ]
    # Driver CPU is left out: the kernel counts it in 10 ms ticks, so every
    # native driver's tens of milliseconds are a tie.


def own_trip(what, row):
    """navigera's warm eval is timed by a client in another process, one JSON
    line each way over `serve`'s stdin and stdout; every library times its
    eval inside its own process. Where the run has navigera's own round trip
    (`engine_mean_ms`, timed inside `serve`), the loss line says both. The
    compared number stays the client's: it is what a `serve` client gets."""
    own = (row.get("eval") or {}).get("engine_mean_ms") if what == "warm eval" else None
    return f" through `serve` from another process (its own round trip {own:.2f} ms)" if own else ""


if serve:
    for what, get, fmt in measures:
        mine = get(serve)
        rivals = [(get(r), r) for r in others if get(r) is not None]
        if mine is None or not rivals:
            continue
        v, r = min(rivals, key=lambda t: t[0])
        if v < mine * (1 - TIE):
            losses.append(f"{what}: {short(r)} {fmt(v)}, navigera {fmt(mine)}{own_trip(what, serve)}")
# The same measures on chrome-headless-shell: navigera against go-rod there.
if shell and gorod_shell:
    for what, get, fmt in measures:
        mine, v = get(shell), get(gorod_shell)
        if mine is not None and v is not None and v < mine * (1 - TIE):
            losses.append(f"{what} on chrome-headless-shell: {short(gorod_shell)} {fmt(v)}, "
                          f"navigera {fmt(mine)}{own_trip(what, shell)}")
nav_agent = next((a for a in agent if a["name"] == "navigera" and a.get("wall_s")), None)
if nav_agent:
    def kb(key):
        return lambda a: (a.get(key) or 0) / 1024 or None
    for what, get, fmt in [
        ("agent session, start to first page", first_of, lambda v: f"{v:.0f} ms"),
        ("agent session, time per step once the first page is open", step_of, lambda v: f"{v:.1f} ms"),
        ("snapshot size", kb("snapshot_bytes"), lambda v: f"{v:.0f} KB"),
        ("1000-row snapshot size", kb("snapshot_b_bytes"), lambda v: f"{v:.0f} KB"),
    ]:
        mine = get(nav_agent)
        # `--slim` reads page text, not a snapshot: no size to compare.
        rivals = [(get(a), a) for a in agent if not a["name"].startswith("navigera") and a.get("wall_s") and get(a)
                  and not ("snapshot" in what and a["name"].endswith("--slim"))]
        if mine is None or not rivals:
            continue
        v, a = min(rivals, key=lambda t: t[0])
        if v < mine * (1 - TIE):
            losses.append(f"{what}: {tool(a)} {fmt(v)}, navigera {fmt(mine)}")
# Memory of the most agents open at once: navigera as it runs by default.
held = {p_["name"]: next((r_["pss_mb"] for r_ in reversed(p_["runs"]) if "pss_mb" in r_), None) for p_ in par}
if par and held.get("navigera"):
    v, name = min(((v, n) for n, v in held.items() if v and not n.startswith("navigera")), default=(None, None))
    if v and v < held["navigera"] * (1 - TIE):
        losses.append(f"memory with {par[0]['runs'][-1]['n']} agents open: {tool({'name': name})} {v:.0f} MB, "
                      f"navigera {held['navigera']:.0f} MB")


def ops_engine(o):
    """The browser an ops arm drives: the Firefox arms say so in their name."""
    return "Firefox" if "Firefox" in o["name"] else "Chrome"


def ops_build(o):
    """The browser build an ops arm recorded (publish.json browser_info), or None."""
    info = o.get("browser_info") or []
    info = info[0] if isinstance(info, list) and info else info
    return info.get("browser_build") if isinstance(info, dict) else None


def nav_partner(o, nav_arms):
    """The navigera arm a rival is ranked against: the one on the rival's own
    browser build when the run has one (Vibium against navigera on Vibium's
    Firefox), else the plain arm for its engine (navigera / navigera Firefox)."""
    engine = ops_engine(o)
    same = [n for n in nav_arms if ops_engine(n) == engine]
    build = ops_build(o)
    for n in same:
        if build and ops_build(n) == build:
            return n
    plain = "navigera Firefox" if engine == "Firefox" else "navigera"
    return next((n for n in same if n["name"] == plain), same[0] if same else None)


def rank_ms(op, cell):
    if op in MEAN_RANKED and cell.get("mean_ms") is not None:
        return cell["mean_ms"]
    return cell.get("median_ms")


# Per-op losses: each navigera arm against the tools on its own browser
# (navigera against the Chrome tools, navigera Firefox against the Firefox
# ones): a capture or a read on another browser is another engine's cost.
# Only against tools that took the same number of calls (the form-batch
# cell is 1 call for batch tools, 4 for the rest). Incomplete cells are
# left out entirely: a partial median is not a ranking, for navigera or for
# a rival. The screenshot is ranked at one viewport (screenshot-720): the
# default-viewport row captures each tool's own size, unequal pixel counts.
# A Firefox tool on another build than navigera's is ranked against
# navigera on that same build when the run has such an arm (nav_partner).
# An A/B's baseline build and A/A arms are yardsticks, not navigera arms
# to rank.
nav_arms = [o for o in ops if o["name"].startswith("navigera")
            and not o["name"].endswith(("(baseline)", "(A/A)"))]
for nav_ops in nav_arms:
    engine = ops_engine(nav_ops)
    for op in (o for o in OP_NAMES if o != "screenshot"):
        mine = (nav_ops.get("cells") or {}).get(op) or {}
        mine_ms, mine_calls = rank_ms(op, mine), mine.get("calls")
        if mine_ms is None or mine.get("incomplete"):
            continue
        rivals = []
        for o in ops:
            if (o["name"].startswith("navigera") or not o.get("cells") or ops_engine(o) != engine
                    or nav_partner(o, nav_arms) is not nav_ops):
                continue
            cell = o["cells"].get(op) or {}
            if (rank_ms(op, cell) is not None and not cell.get("incomplete")
                    and cell.get("calls") == mine_calls):
                rivals.append((rank_ms(op, cell), o))
        if not rivals:
            continue
        v, o = min(rivals, key=lambda t: t[0])
        if v < mine_ms * (1 - TIE):
            on = "" if engine == "Chrome" else f" on {engine}"
            # A screenshot loss names both PNG sizes: the faster file can be the larger.
            stat = " (mean)" if op in MEAN_RANKED and mine.get("mean_ms") is not None else ""
            losses.append(f"{op_name(op, code=False)} per call{on}{stat}: {tool(o)} {v:.1f} ms{png_note(o['cells'][op])}, "
                          f"{nav_ops['name']} {mine_ms:.1f} ms{png_note(mine)}")
loss_text = ("Where another tool did better in this run (by more than 2%): " + "; ".join(losses) + "."
             if losses else "No other tool did better than navigera by more than 2% on any measure in this run.")

if page_path:
    page = ["# Benchmarks", ""] + [("## " + x[4:]) if x.startswith("### ") else x for x in lines[2:]]
    lose = [("# " if losses_path else "## ") + "Where navigera is not ahead", "", numbers + ".", "",
            "Each measure of the benchmarks on which another tool beat navigera in this",
            "run by more than 2%, from its publish.json: navigera on Chrome against every",
            "other driver on the same Chrome, navigera on chrome-headless-shell against",
            "go-rod on it, navigera against every other agent tool, and each op",
            "against the tools on the same browser (Chrome, or Firefox for navigera",
            "Firefox; a Firefox tool against navigera on that tool's own Firefox build",
            "when the run has navigera on it). Closer",
            "than 2% is a tie. Driver CPU is left out: the kernel counts it in 10 ms",
            "ticks, so every native driver ties.", ""]
    lose += [f"- {x[0].upper() + x[1:]}." for x in losses] or ["- None in this run."]
    lose.append("")
    if any(x.startswith("snapshot") and " on Firefox" in x.split(":")[0] for x in losses):
        # Measured apart from the bench, so the runs are named here.
        lose += ["Why a Firefox snapshot is slower: navigera's read of a Firefox page",
                 "takes in more than Vibium's `a11yTree`, which lists elements only: text",
                 "nodes, computed styles, boxes and every attribute, for the page's text,",
                 "what is hidden and what can be clicked. With one Firefox binary for",
                 "both (run [50119714535](https://github.com/andrey-usa/navigera/actions/runs/50119714535),",
                 "page_a), a fresh read took navigera 19.1 ms and Vibium's API 13.3 ms:",
                 "navigera's work in the page was about twice Vibium's (18.7 against 9.4",
                 "ms, profiled), and its 146 KB answer cost about 3.4 ms more outside the",
                 "page than an eval that returns a number. Since 0.20.0 a read of a page",
                 "unchanged since the last whole-page read prints that read again.", ""]
    if any(x.split(":")[0].split(" ")[0] == "goto" and " on Firefox" in x.split(":")[0] for x in losses):
        # Measured apart from the bench (gototimeline probes, 15 gotos per
        # fresh session), so the runs are named here; the later goto is
        # this run's own cell.
        gh = "https://github.com/andrey-usa/navigera/actions/runs/"
        lose += ["Why a Firefox goto right after launch is slower: navigera's goto answer",
                 "says what the page is once it has loaded (its url, title and document",
                 "status, read in one script call, then the tab list), and Firefox",
                 "answers that read slowly in its first seconds: 8.6 ms on the first",
                 f"gotos of a session, 1.5 ms later (run [50551609620]({gh}50551609620)).",
                 "How far behind those first gotos are depends on the runner's CPU:",
                 "15.1 ms behind Puppeteer's (median of the paired differences) on a",
                 f"Xeon 6975P-C (run [50548776917]({gh}50548776917)),",
                 f"not resolved on an AMD EPYC 7763 (run [50550778343]({gh}50550778343)).",
                 "From a session's 11th goto on, navigera's were 20 to 28 ms faster",
                 "than Puppeteer's in each of those runs."]
        plain = next((n for n in nav_arms if n["name"] == "navigera Firefox"), None)
        mine = ((plain or {}).get("cells") or {}).get("goto-later") or {}
        later = []
        for o in ops:
            cell = (o.get("cells") or {}).get("goto-later") or {}
            if (plain and not o["name"].startswith("navigera") and ops_engine(o) == "Firefox"
                    and nav_partner(o, nav_arms) is plain and cell.get("median_ms") is not None
                    and not cell.get("incomplete") and cell.get("calls") == mine.get("calls")):
                later.append((cell["median_ms"], o))
        if mine.get("median_ms") is not None and not mine.get("incomplete") and later:
            v, o = min(later, key=lambda t: t[0])
            lose[-1] += (f" In this run, later in each round (`goto-later`), navigera Firefox"
                         f" took {mine['median_ms']:.1f} ms and the fastest other Firefox tool,"
                         f" {tool(o)}, {v:.1f} ms.")
        lose.append("")
    if losses_path:
        open(losses_path, "w").write("\n".join(lose))
    else:
        page += lose
    open(page_path, "w").write("\n".join(page))
    site = "https://navigera.dev/benchmarks/results.html"
    head = ["## Benchmarks", "",
            f"One scripted session (goto, evals, fill and click, a screenshot, a second",
            f"tab) driven by each tool against the same headless Chrome, in one CI run",
            f"({numbers[len('Numbers: '):]}, {date}, GitHub's `{runner}`); each",
            "driver's extracted data is checked identical:", "",
            "| driver | session | cold start | warm eval | its own memory |",
            "|---|---|---|---|---|"]
    picks = [r for r in chrome if r["name"] in ("nv-serve", "gorod", "puppeteer", "playwright", "playwright-bun")]
    for r in sorted(picks, key=lambda r: r["session"]["wall_s"]):
        ev = (r.get("eval") or {}).get("mean_ms")
        head.append(f"| {short(r)} | {r['session']['wall_s']:.2f} s | {mid(r.get('cold')):.2f} s | "
                    + (f"{ev:.2f} ms" if ev is not None else "—") + f" | {r['session']['driver_rss_mb']:.0f} MB |")
    head.append("")
    calls = [a for a in agent if a.get("wall_s") and a["name"] in
             ("navigera", "agent-browser", "Playwright MCP", "Chrome DevTools MCP", "Chrome DevTools MCP --slim",
              "playwright-cli", "browser-use") and step_of(a)]
    if calls:
        def ranked(get, fmt):
            return ", ".join(f"{fmt(get(a))} with {tool(a)}" for a in sorted(calls, key=get))
        head += ["Through an agent's tool calls, the browser starts and opens its first page in "
                 + ranked(first_of, lambda v: f"{v / 1000:.2f} s") + ". Each step after that takes "
                 + ranked(step_of, lambda v: f"{v:.0f} ms") + " (same run).", ""]
    head += [loss_text, "",
             f"Every table, the method and how to rerun it: [Benchmarks]({site}).", ""]
    lines = head

text = open(readme_path).read()
start = text.index("## Benchmarks")
rest = text.find("\n## ", start + 1)
if not page_path:
    rest = text.index("## Agent eval") - 1 if "## Agent eval" in text else text.index("## Working on this repo") - 1
end = rest + 1 if rest >= 0 else len(text)
text = text[:start] + "\n".join(lines) + "\n" + text[end:]
open(readme_path, "w").write(text)


def own_figures(text, engine, name, how):
    """The page with `engine`'s one sentence of numbers from this run."""
    row = next((r for r in rows if r["name"] == "nv-" + engine), None)
    if not row or not row["session"].get("browser_pss_mb"):
        return text  # not in this run: the sentence keeps the run it cites
    s = row["session"]
    wall = statistics.median(s.get("runs_wall_s") or [s["wall_s"]])
    said = (f"In the benchmark session{how} {name} used {s['browser_pss_mb']:.0f} MB of memory and navigera "
            f"finished in {wall:.2f} s "
            f"([run\0{run_id}](https://github.com/andrey-usa/navigera/actions/runs/{run_id})).")  # \0: no break in the link
    said = textwrap.fill(said, 78, initial_indent="  ", subsequent_indent="  ",
                         break_long_words=False, break_on_hyphens=False).replace("\0", " ")
    at = text.index(f"- **`--engine {engine}`**")
    found = re.compile(r"^  In the benchmark session.*?\)\)\.$", re.M | re.S).search(text, at)
    following = text.find("\n- **`--engine", at + 1)
    if not found or (following >= 0 and found.start() > following):
        sys.exit(f"{browsers_path}: no line opens \"In the benchmark session\" under --engine {engine}")
    return text[:found.start()] + said + text[found.end():]


if browsers_path:
    page = open(browsers_path).read()
    page = own_figures(page, "lightpanda", "Lightpanda", ", with one tab,")
    page = own_figures(page, "moli", "Moli", "")
    open(browsers_path, "w").write(page)
print("README" + "".join(f", {p}" for p in (page_path, losses_path, ops_path, browsers_path) if p) + " updated from run", run_id)
