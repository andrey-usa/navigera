# Benchmarks

Numbers: [bench run 51485704073](https://github.com/andrey-usa/navigera/actions/runs/51485704073).

Same scripted session (launch → goto listing → title/count/extract evals →
fill+click filter → visible-count eval → screenshot → new tab → goto detail →
title/row-count evals → close) driven against the same headless browser by
each driver. Fixtures are deterministic and local (500-card listing,
1000-row detail). navigera is the static Linux binary the releases ship.
Reps are interleaved across contenders.

| contender | session wall, best (median) of 3 | warm eval mean (200×) | cold start, median (best) of 15 | driver CPU (own) | driver peak RSS (own) | browser memory (PSS) |
|---|---|---|---|---|---|---|
| `nv-serve` (this repo on Chrome) | **0.54s** (0.55) | 0.46 ms | **0.26s** (0.24) | **<10 ms** | **8 MB** | 343 MB |
| `gorod` (go-rod 0.116.2, Go) | 0.68s (0.70) | **0.43 ms** | 0.30s (0.29) | **20 ms** | 12 MB | 393 MB |
| `chromiumoxide` 0.9.1 (Rust) | 0.75s (0.77) | 0.82 ms | 0.39s (0.34) | **10 ms** | 9 MB | 452 MB |
| `puppeteer-core` 26.3.0 (Node) | 0.90s (0.94) | 0.63 ms | 0.56s (0.55) | 0.36 s | 81 MB | 371 MB |
| `chromedp` 0.24.0 (Go) | 0.91s (0.92) | 0.51 ms | 0.52s (0.45) | **40 ms** | **8 MB** | 439 MB |
| `chromey` 3.0.0 (Rust, maintained chromiumoxide fork) | 0.96s (0.97) | 0.89 ms | 0.37s (0.34) | 50 ms | 21 MB | 456 MB |
| `playwright-core` 1.66.1 (Bun 1.5.0) | 1.10s (1.11) | 0.91 ms | 0.65s (0.63) | 0.52 s | 98 MB | 403 MB |
| `playwright-core` 1.66.1 (Node) | 1.23s (1.23) | 0.99 ms | 0.76s (0.73) | 0.59 s | 141 MB | 396 MB |

Measured 2026-12-24 on GitHub-hosted `ubuntu-24.04, image 20261129.29.1` (AMD EPYC 7763 64-Core Processor — 4 vCPU · Chrome 158.0.8127.88).
Every driver produced byte-identical extracted data and counts (the
correctness gate). Session wall is the best of N, the median in brackets;
cold start and the live-site rows rank by the median, the best run in brackets.
The ladder reruns weekly ([`bench.yml`](https://github.com/andrey-usa/navigera/blob/master/.github/workflows/bench.yml)) against
the latest contender releases; runners vary, so compare rows within one run.

**How driver CPU/RSS are measured.** Each driver's *own* `utime+stime`,
read from its zombie's `/proc/<pid>/stat` before reaping (`waitid` with
`WNOWAIT`), and its own VmHWM; the kernel's 10 ms ticks make anything under
~50 ms a tie (`wait4` would add in every reaped child, the artifact earlier
versions of this table reported). Browser memory is the whole process tree in 5 more runs of the
session, apart from the timed ones: every browser process's PSS (shared pages
split, so each counts once) read together every 50 ms; the median of
the runs' peaks. (Readings taken at different moments and summed, as before,
can count shared pages twice when the browser starts a process, and miss short peaks.)

**Reading the table**: every driver runs the same Google Chrome; on it, nv-serve (0.54s) is ahead of the fastest other driver, gorod (0.68s).

On chrome-headless-shell, the same session, two tools:

| contender | session wall, best (median) of 3 | warm eval mean (200×) | cold start, median (best) of 15 | driver CPU (own) | driver peak RSS (own) | browser memory (PSS) |
|---|---|---|---|---|---|---|
| `nv-shell` (this repo on chrome-headless-shell) | **0.32s** (0.32) | 0.43 ms | **0.09s** (0.08) | **<10 ms** | **8 MB** | 213 MB |
| `gorod-shell` (go-rod 0.116.2, Go, on chrome-headless-shell) | 0.41s (0.43) | **0.39 ms** | 0.11s (0.10) | **20 ms** | 12 MB | 242 MB |

## Real-world (public internet, median of 9, same run)

example.com goto → title check: 8 of 8 pass; nv-serve 0.34s, gorod 0.39s, chromiumoxide 0.46s, chromey 0.48s, chromedp 0.61s, puppeteer 0.64s, playwright-bun 0.76s, playwright 0.86s.

GitHub browse (awesome-list scroll + trending click-through): 8 of 8 pass; gorod 3.38s, puppeteer 3.48s, chromiumoxide 3.58s, nv-serve 3.62s, chromey 3.62s, chromedp 3.64s, playwright-bun 3.92s, playwright 4.06s.
navigera's click returns once the new page has settled; the other drivers'
clicks return at once and they then poll the URL, so the browse rows do not
time the same readiness. The example.com check is the title; h1 is read, not checked.
On chrome-headless-shell: example.com nv-shell 0.17s, gorod-shell 0.19s; GitHub browse gorod-shell 3.00s, nv-shell 3.21s.
Live pages change between runs, so these are informational, not part of the
correctness gate.

**CDP transport A/B** (same build and run): `--remote-debugging-pipe` (default on Linux/macOS)
vs a DevTools WebSocket port: cold start 0.26s vs 0.26s (medians),
session 0.54s vs 0.55s. No speed difference: the WebSocket handshake itself is ~10 ms. The pipe is the default for two other reasons:
it opens no TCP port that another local process could attach to, and Chrome exits when
navigera dies (EOF on its command pipe), so a killed agent leaks no browser
(`tests/edge_cases.rs`; on Windows, which has no pipe transport here, a
kill-on-close job object gives the same guarantee).

## Agent tools (scripted, warm session, medians of 9)

The same canonical session plus one page snapshot, driven as an agent's
tool calls: CLI tools run one process per step, MCP servers get one
`tools/call` per step over a persistent connection.
Tools start their browser in different calls, so its start is a column of
its own: from nothing running to the first page open. `per step` is the mean
of the eleven steps after that, the same ones for every tool.
Snapshot sizes are each tool's default output, what the agent reads.
Outside the session's total, each tool also snapshots the 1000-row page,
and navigera starts a second agent's session while the first one's browser
is up.

| tool | kind | calls | total wall | start to first page | per step | snapshot | its size | 1000-row snapshot | its size | 2nd session start | gate |
|---|---|---|---|---|---|---|---|---|---|---|---|
| `navigera` (this repo) | CLI | 14 | 0.60s | 314 ms | 25 ms | 24 ms | 34 KB | 33 ms | 27 KB | 76 ms | ✓ |
| `navigera`, known steps in `batch` | CLI | 6 | 0.58s | — | — | 25 ms | 34 KB | 35 ms | 27 KB | — | ✓ |
| `agent-browser` 0.45.0 (Vercel Labs, Rust) | CLI | 13 | 1.28s | 733 ms | 35 ms | 124 ms | 44 KB | 341 ms | 116 KB | — | ✓ |
| `playwright-cli` 0.1.27 (Microsoft) | CLI | 13 | 9.95s | 1281 ms | 749 ms | 435 ms | 51 KB | 531 ms | 144 KB | — | ✓ |
| Playwright MCP 0.0.88 (Microsoft) | MCP | 13 | 5.17s | 935 ms | 375 ms | 57 ms | 51 KB | 156 ms | 144 KB | — | ✓ |
| Chrome DevTools MCP 1.17.0 (Google) | MCP | 13 | 3.33s | 1068 ms | 194 ms | 99 ms | 34 KB | 308 ms | 78 KB | — | ✓ |
| Chrome DevTools MCP 1.17.0 `--slim` (Google) | MCP | 12 | 1.34s | 923 ms | 26 ms | 6 ms | 13 KB | 6 ms | 38 KB | — | ✓ |
| `browser-use` 1.0.12 | CLI | 13 | 5.46s | 1305 ms | 355 ms | 307 ms | 64 KB | 648 ms | 198 KB | — | ✓ |

A step's time includes process start (CLI) or JSON-RPC (MCP), the hop to
the daemon, and the CDP work. Playwright's tool backend, shared by
playwright-cli and Playwright MCP, waits a fixed 500 ms after every action;
playwright-cli also starts a Node process per step. `batch` saves calls, an
agent's turns, not time; its calls hold several steps each, so it has no
time per step.

`--slim` has three tools (navigate, evaluate, screenshot): it fills and clicks
by script, not with real mouse and keyboard events, opens the second page in
the same tab, and its `snapshot` is the page's text, with nothing to act on.

browser-use attaches to a running Chrome, so its start is the bench launching
one; each step is a Python cell, and its snapshot is the accessibility tree
printed through its `cdp()` route, as it has no snapshot command.

Per op: [Matched operations](https://navigera.dev/benchmarks/operations.html).

## Parallel agents (memory, same run)

N agents, each with a session of its own, all open at once on the listing
after a snapshot. Memory is every process the tool started (browsers,
daemons, servers), summed as PSS.
browser-use's agents share one Chrome and its cookies, a tab each; navigera's
share one Chrome with cookies of their own; the others start one each.

| tool | 1 agent | 4 agents | 8 agents | per extra agent |
|---|---|---|---|---|
| `navigera` (sessions share one browser) | 332 MB | 460 MB | 636 MB | 43 MB |
| `navigera --own-browser` (a browser each) | 332 MB | 699 MB | 1146 MB | 116 MB |
| `agent-browser` 0.45.0 (Vercel Labs, Rust) | 495 MB | 1256 MB | 2227 MB | 247 MB |
| `playwright-cli` 0.1.27 (Microsoft) | 520 MB | 1293 MB | 2285 MB | 252 MB |
| Playwright MCP 0.0.88 (Microsoft) | 521 MB | 1294 MB | 2292 MB | 253 MB |
| Chrome DevTools MCP 1.17.0 (Google) | 549 MB | 1378 MB | 2462 MB | 273 MB |
| Chrome DevTools MCP 1.17.0 `--slim` (Google) | 529 MB | 1316 MB | 2338 MB | 258 MB |
| `browser-use` 1.0.12 | 449 MB | 536 MB | 608 MB | 23 MB |

## Other browsers

The same run also drives navigera in Brave, Edge, Lightpanda and Moli. Browsers are built for
different work, so this page compares tools and not browsers. The numbers for
each browser are in the run's `publish.json`.
