# Benchmarks

Numbers: [bench run 50994580658](https://github.com/andrey-usa/navigera/actions/runs/50994580658).

Same scripted session (launch → goto listing → title/count/extract evals →
fill+click filter → visible-count eval → screenshot → new tab → goto detail →
title/row-count evals → close) driven against the same headless browser by
each driver. Fixtures are deterministic and local (500-card listing,
1000-row detail). navigera is the static Linux binary the releases ship.
Reps are interleaved across contenders.

| contender | session wall, best (median) of 3 | warm eval mean (200×) | cold start, median (best) of 15 | driver CPU (own) | driver peak RSS (own) | browser memory (PSS) |
|---|---|---|---|---|---|---|
| `nv-shell` (this repo on chrome-headless-shell) | **0.25s** (0.26) | 0.29 ms | **0.08s** (0.07) | **<10 ms** | **8 MB** | 230 MB |
| `gorod-shell` (go-rod 0.116.2, Go, on chrome-headless-shell) | 0.35s (0.39) | **0.23 ms** | 0.09s (0.08) | **20 ms** | 12 MB | 229 MB |
| `nv-serve` (this repo on Chrome) | 0.44s (0.45) | 0.34 ms | 0.21s (0.20) | **<10 ms** | **8 MB** | 348 MB |
| `nv-brave` (this repo on Brave) | 0.48s (0.48) | 0.29 ms | 0.23s (0.21) | **<10 ms** | **8 MB** | 617 MB |
| `nv-edge` (this repo on Edge) | 0.51s (0.54) | 0.32 ms | 0.26s (0.26) | **<10 ms** | **8 MB** | 752 MB |
| `gorod` (go-rod 0.116.2, Go) | 0.55s (0.62) | 0.32 ms | 0.24s (0.22) | **20 ms** | 12 MB | 391 MB |
| `chromiumoxide` 0.9.1 (Rust) | 0.61s (0.65) | 0.52 ms | 0.31s (0.27) | **<10 ms** | 10 MB | 442 MB |
| `puppeteer-core` 26.3.0 (Node) | 0.77s (0.80) | 0.52 ms | 0.45s (0.42) | 0.29 s | 81 MB | 372 MB |
| `chromedp` 0.24.0 (Go) | 0.79s (0.80) | 0.38 ms | 0.40s (0.34) | **30 ms** | **8 MB** | 433 MB |
| `chromey` 3.0.0 (Rust, maintained chromiumoxide fork) | 0.80s (0.86) | 0.59 ms | 0.29s (0.27) | 50 ms | 22 MB | 449 MB |
| `playwright-core` 1.66.1 (Bun 1.5.0) | 0.89s (0.90) | 0.69 ms | 0.52s (0.49) | 0.41 s | 99 MB | 406 MB |
| `playwright-core` 1.66.1 (Node) | 0.98s (0.98) | 0.75 ms | 0.61s (0.58) | 0.46 s | 141 MB | 380 MB |
| `nv-lightpanda` (this repo on Lightpanda, 1 tab) | 0.17s (0.17) | 0.35 ms | 0.11s (0.11) | **<10 ms** | 9 MB | 33 MB |

Measured 2026-12-22 on GitHub-hosted `ubuntu-24.04, image 20261129.29.1` (AMD EPYC 9V74 80-Core Processor — 4 vCPU · Chrome 158.0.8127.88).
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

**Reading the table**: every driver but `nv-shell`, `gorod-shell`, `nv-edge` and `nv-brave` runs the same Google Chrome; on it, nv-serve (0.44s) is ahead of the fastest other driver, gorod (0.55s). `nv-shell`'s lead is partly chrome-headless-shell's, a lighter build; its pair is `gorod-shell` (0.35s), go-rod on the same shell.

## Real-world (public internet, median of 9, same run)

example.com goto → title check: 12 of 12 pass; nv-shell 0.15s, gorod-shell 0.18s, nv-serve 0.28s, nv-brave 0.31s, gorod 0.32s, nv-edge 0.35s, chromey 0.37s, chromiumoxide 0.37s, chromedp 0.51s, puppeteer 0.54s, playwright-bun 0.61s, playwright 0.72s.

GitHub browse (awesome-list scroll + trending click-through): 12 of 12 pass; gorod-shell 2.81s, gorod 3.04s, nv-shell 3.05s, puppeteer 3.15s, chromiumoxide 3.29s, chromedp 3.30s, chromey 3.33s, nv-brave 3.39s, nv-serve 3.43s, playwright-bun 3.50s, nv-edge 3.62s, playwright 3.63s.
navigera's click returns once the new page has settled; the other drivers'
clicks return at once and they then poll the URL, so the browse rows do not
time the same readiness. The example.com check is the title; h1 is read, not checked.
Live pages change between runs, so these are informational, not part of the
correctness gate.

**CDP transport A/B** (same build and run): `--remote-debugging-pipe` (default on Linux/macOS)
vs a DevTools WebSocket port: cold start 0.21s vs 0.20s (medians),
session 0.44s vs 0.46s. No speed difference: the WebSocket handshake itself is ~10 ms. The pipe is the default for two other reasons:
it opens no TCP port that another local process could attach to, and Chrome exits when
navigera dies (EOF on its command pipe), so a killed agent leaks no browser
(`tests/edge_cases.rs`; on Windows, which has no pipe transport here, a
kill-on-close job object gives the same guarantee).

## Agent tools (scripted, warm session, best of 3)

The same canonical session plus one page snapshot, driven as an agent's
tool calls: CLI tools run one process per step, MCP servers get one
`tools/call` per step over a persistent connection.
Snapshot sizes are each tool's default output, what the agent reads.
Outside the session's total, each tool also snapshots the 1000-row page,
and navigera starts a second agent's session while the first one's browser
is up.

| tool | kind | calls | total wall | per call | snapshot | its size | 1000-row snapshot | its size | 2nd session start | gate |
|---|---|---|---|---|---|---|---|---|---|---|
| `navigera` (this repo) | CLI | 14 | 0.48s | 21 ms | 23 ms | 34 KB | 32 ms | 41 KB | 59 ms | ✓ |
| `navigera` on chrome-headless-shell | CLI | 14 | 0.31s | 18 ms | 19 ms | 34 KB | 29 ms | 41 KB | 27 ms | ✓ |
| `navigera`, known steps in `batch` | CLI | 6 | 0.47s | 63 ms | 19 ms | 34 KB | 27 ms | 41 KB | — | ✓ |
| `agent-browser` 0.45.0 (Vercel Labs, Rust) | CLI | 13 | 1.09s | 81 ms | 85 ms | 44 KB | 254 ms | 116 KB | — | ✓ |
| `playwright-cli` 0.1.27 (Microsoft) | CLI | 13 | 8.47s | 676 ms | 321 ms | 51 KB | 388 ms | 144 KB | — | ✓ |
| Playwright MCP 0.0.88 (Microsoft) | MCP | 13 | 4.85s | 369 ms | 47 ms | 51 KB | 120 ms | 144 KB | — | ✓ |
| Chrome DevTools MCP 1.17.0 (Google) | MCP | 13 | 3.06s | 210 ms | 72 ms | 34 KB | 230 ms | 78 KB | — | ✓ |

Per-call time includes process start (CLI) or JSON-RPC (MCP), the hop to
the daemon, and the CDP work. Playwright's tool backend, shared by
playwright-cli and Playwright MCP, waits a fixed 500 ms after every action;
playwright-cli also starts a Node process per step. `batch` saves calls, an
agent's turns, not time.

Per op: [Matched operations](https://andrey-usa.github.io/navigera/benchmarks/operations.html).

## Parallel agents (memory, same run)

N agents, each with a session of its own, all open at once on the listing
after a snapshot. Memory is every process the tool started (browsers,
daemons, servers), summed as PSS.
| tool | 1 agent | 4 agents | 8 agents | per extra agent |
|---|---|---|---|---|
| `navigera` (sessions share one browser) | 332 MB | 462 MB | 636 MB | 44 MB |
| `navigera --own-browser` (a browser each) | 333 MB | 690 MB | 1143 MB | 116 MB |
| `agent-browser` 0.45.0 (Vercel Labs, Rust) | 495 MB | 1260 MB | 2217 MB | 246 MB |
| `playwright-cli` 0.1.27 (Microsoft) | 522 MB | 1295 MB | 2290 MB | 253 MB |
| Playwright MCP 0.0.88 (Microsoft) | 523 MB | 1293 MB | 2303 MB | 254 MB |
| Chrome DevTools MCP 1.17.0 (Google) | 549 MB | 1359 MB | 2424 MB | 268 MB |

**Lightpanda** (experimental) passes the same correctness gate in
0.17s with ~33 MB of browser memory. It has no
rendering engine and one tab, so it is listed apart from the Chrome ranking.
