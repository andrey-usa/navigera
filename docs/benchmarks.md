# Benchmarks

Numbers: [bench run 51202741128](https://github.com/andrey-usa/navigera/actions/runs/51202741128).

Same scripted session (launch → goto listing → title/count/extract evals →
fill+click filter → visible-count eval → screenshot → new tab → goto detail →
title/row-count evals → close) driven against the same headless browser by
each driver. Fixtures are deterministic and local (500-card listing,
1000-row detail). navigera is the static Linux binary the releases ship.
Reps are interleaved across contenders.

| contender | session wall, best (median) of 3 | warm eval mean (200×) | cold start, median (best) of 15 | driver CPU (own) | driver peak RSS (own) | browser memory (PSS) |
|---|---|---|---|---|---|---|
| `nv-shell` (this repo on chrome-headless-shell) | **0.30s** (0.31) | 0.44 ms | **0.09s** (0.08) | **<10 ms** | **8 MB** | 216 MB |
| `gorod-shell` (go-rod 0.116.2, Go, on chrome-headless-shell) | 0.40s (0.40) | **0.41 ms** | 0.11s (0.10) | **20 ms** | 12 MB | 237 MB |
| `nv-brave` (this repo on Brave) | 0.53s (0.55) | 0.42 ms | 0.28s (0.26) | **<10 ms** | **8 MB** | 601 MB |
| `nv-serve` (this repo on Chrome) | 0.54s (0.54) | 0.48 ms | 0.24s (0.24) | **<10 ms** | **8 MB** | 335 MB |
| `nv-edge` (this repo on Edge) | 0.62s (0.62) | 0.48 ms | 0.33s (0.32) | **10 ms** | **8 MB** | 745 MB |
| `gorod` (go-rod 0.116.2, Go) | 0.69s (0.70) | 0.41 ms | 0.29s (0.28) | **20 ms** | 12 MB | 387 MB |
| `chromiumoxide` 0.9.1 (Rust) | 0.75s (0.75) | 0.81 ms | 0.37s (0.33) | **20 ms** | 9 MB | 454 MB |
| `chromedp` 0.24.0 (Go) | 0.89s (0.93) | 0.54 ms | 0.48s (0.44) | **40 ms** | **8 MB** | 439 MB |
| `puppeteer-core` 26.3.0 (Node) | 0.89s (0.90) | 0.66 ms | 0.54s (0.53) | 0.35 s | 81 MB | 367 MB |
| `chromey` 3.0.0 (Rust, maintained chromiumoxide fork) | 0.98s (1.00) | 0.79 ms | 0.36s (0.33) | 50 ms | 22 MB | 446 MB |
| `playwright-core` 1.66.1 (Bun 1.5.0) | 1.04s (1.09) | 0.92 ms | 0.62s (0.61) | 0.49 s | 98 MB | 392 MB |
| `playwright-core` 1.66.1 (Node) | 1.17s (1.18) | 0.97 ms | 0.74s (0.72) | 0.56 s | 140 MB | 395 MB |
| `nv-lightpanda` (this repo on Lightpanda, 1 tab) | 0.19s (0.19) | 0.52 ms | 0.11s (0.11) | **<10 ms** | 9 MB | 32 MB |

Measured 2026-12-23 on GitHub-hosted `ubuntu-24.04, image 20261129.29.1` (AMD EPYC 7763 64-Core Processor — 4 vCPU · Chrome 158.0.8127.88).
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

**Reading the table**: every driver but `nv-shell`, `gorod-shell`, `nv-edge` and `nv-brave` runs the same Google Chrome; on it, nv-serve (0.54s) is ahead of the fastest other driver, gorod (0.69s). `nv-shell`'s lead is partly chrome-headless-shell's, a lighter build; its pair is `gorod-shell` (0.40s), go-rod on the same shell.

## Real-world (public internet, median of 9, same run)

example.com goto → title check: 12 of 12 pass; nv-shell 0.25s, gorod-shell 0.26s, nv-serve 0.36s, nv-brave 0.39s, gorod 0.42s, chromey 0.43s, nv-edge 0.44s, chromiumoxide 0.45s, chromedp 0.60s, puppeteer 0.65s, playwright-bun 0.76s, playwright 0.86s.

GitHub browse (awesome-list scroll + trending click-through): 12 of 12 pass; gorod-shell 2.95s, nv-shell 3.09s, gorod 3.33s, nv-serve 3.37s, nv-brave 3.52s, puppeteer 3.53s, chromiumoxide 3.56s, chromedp 3.66s, chromey 3.69s, nv-edge 3.73s, playwright-bun 3.73s, playwright 4.00s.
navigera's click returns once the new page has settled; the other drivers'
clicks return at once and they then poll the URL, so the browse rows do not
time the same readiness. The example.com check is the title; h1 is read, not checked.
Live pages change between runs, so these are informational, not part of the
correctness gate.

**CDP transport A/B** (same build and run): `--remote-debugging-pipe` (default on Linux/macOS)
vs a DevTools WebSocket port: cold start 0.24s vs 0.25s (medians),
session 0.54s vs 0.54s. No speed difference: the WebSocket handshake itself is ~10 ms. The pipe is the default for two other reasons:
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
| `navigera` (this repo) | CLI | 14 | 0.58s | 296 ms | 24 ms | 24 ms | 34 KB | 33 ms | 27 KB | 70 ms | ✓ |
| `navigera` on chrome-headless-shell | CLI | 14 | 0.36s | 138 ms | 19 ms | 22 ms | 34 KB | 33 ms | 27 KB | 33 ms | ✓ |
| `navigera`, known steps in `batch` | CLI | 6 | 0.56s | — | — | 24 ms | 34 KB | 34 ms | 27 KB | — | ✓ |
| `agent-browser` 0.45.0 (Vercel Labs, Rust) | CLI | 13 | 1.30s | 779 ms | 32 ms | 115 ms | 44 KB | 331 ms | 116 KB | — | ✓ |
| `playwright-cli` 0.1.27 (Microsoft) | CLI | 13 | 9.72s | 1235 ms | 733 ms | 413 ms | 51 KB | 506 ms | 144 KB | — | ✓ |
| Playwright MCP 0.0.88 (Microsoft) | MCP | 13 | 5.09s | 906 ms | 371 ms | 57 ms | 51 KB | 152 ms | 144 KB | — | ✓ |
| Chrome DevTools MCP 1.17.0 (Google) | MCP | 13 | 3.24s | 1002 ms | 193 ms | 96 ms | 34 KB | 301 ms | 78 KB | — | ✓ |
| Chrome DevTools MCP 1.17.0 `--slim` (Google) | MCP | 12 | 1.27s | 873 ms | 25 ms | 4 ms | 13 KB | 6 ms | 38 KB | — | ✓ |
| `browser-use` 1.0.12 | CLI | 13 | 5.41s | 1258 ms | 355 ms | 286 ms | 64 KB | 620 ms | 198 KB | — | ✓ |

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

Per op: [Matched operations](https://andrey-usa.github.io/navigera/benchmarks/operations.html).

## Parallel agents (memory, same run)

N agents, each with a session of its own, all open at once on the listing
after a snapshot. Memory is every process the tool started (browsers,
daemons, servers), summed as PSS.
browser-use's agents share one Chrome and its cookies, a tab each; navigera's
share one Chrome with cookies of their own; the others start one each.

| tool | 1 agent | 4 agents | 8 agents | per extra agent |
|---|---|---|---|---|
| `navigera` (sessions share one browser) | 332 MB | 464 MB | 636 MB | 43 MB |
| `navigera --own-browser` (a browser each) | 331 MB | 690 MB | 1143 MB | 116 MB |
| `agent-browser` 0.45.0 (Vercel Labs, Rust) | 497 MB | 1262 MB | 2238 MB | 249 MB |
| `playwright-cli` 0.1.27 (Microsoft) | 524 MB | 1296 MB | 2287 MB | 252 MB |
| Playwright MCP 0.0.88 (Microsoft) | 522 MB | 1295 MB | 2292 MB | 253 MB |
| Chrome DevTools MCP 1.17.0 (Google) | 549 MB | 1386 MB | 2455 MB | 272 MB |
| Chrome DevTools MCP 1.17.0 `--slim` (Google) | 525 MB | 1318 MB | 2326 MB | 257 MB |
| `browser-use` 1.0.12 | 450 MB | 536 MB | 609 MB | 23 MB |

**Lightpanda** (experimental) passes the same correctness gate in
0.19s with ~32 MB of browser memory. It has no
rendering engine and one tab, so it is listed apart from the Chrome ranking.
