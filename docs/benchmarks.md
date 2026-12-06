# Benchmarks

Numbers: [bench run 46640916395](https://github.com/andrey-usa/navigera/actions/runs/46640916395).

Same scripted session (launch → goto listing → title/count/extract evals →
fill+click filter → visible-count eval → screenshot → new tab → goto detail →
title/row-count evals → close) driven against the same headless browser by
each driver. Fixtures are deterministic and local (500-card listing,
1000-row detail). navigera is the static Linux binary the releases ship.
Reps are interleaved across contenders.

| contender | session wall, best (median) of 3 | warm eval mean (200×) | cold start, median (best) of 15 | driver CPU (own) | driver peak RSS (own) | browser memory (PSS) |
|---|---|---|---|---|---|---|
| `nv-shell` (this repo on chrome-headless-shell) | **0.22s** (0.23) | 0.20 ms | **0.06s** (0.06) | **<10 ms** | **8 MB** | 242 MB |
| `gorod-shell` (go-rod 0.116.2, Go, on chrome-headless-shell) | 0.31s (0.31) | **0.13 ms** | 0.08s (0.07) | **10 ms** | 12 MB | 256 MB |
| `nv-serve` (this repo on Chrome) | 0.35s (0.39) | 0.29 ms | 0.18s (0.16) | **<10 ms** | **8 MB** | 337 MB |
| `nv-brave` (this repo on Brave) | 0.41s (0.42) | 0.30 ms | 0.21s (0.20) | **<10 ms** | **8 MB** | 640 MB |
| `nv-edge` (this repo on Edge) | 0.44s (0.44) | 0.28 ms | 0.24s (0.22) | **<10 ms** | **8 MB** | 757 MB |
| `gorod` (go-rod 0.116.2, Go) | 0.47s (0.49) | 0.18 ms | 0.20s (0.19) | **<10 ms** | 12 MB | 393 MB |
| `chromiumoxide` 0.9.1 (Rust) | 0.50s (0.53) | 0.42 ms | 0.27s (0.24) | **<10 ms** | 9 MB | 451 MB |
| `puppeteer-core` 25.19.0 (Node) | 0.59s (0.62) | 0.43 ms | 0.36s (0.36) | 0.24 s | 81 MB | 363 MB |
| `chromedp` 0.24.0 (Go) | 0.60s (0.62) | 0.24 ms | 0.34s (0.31) | **20 ms** | **8 MB** | 445 MB |
| `chromey` 3.0.0 (Rust, maintained chromiumoxide fork) | 0.74s (0.76) | 0.36 ms | 0.25s (0.24) | **20 ms** | 17 MB | 451 MB |
| `playwright-core` 1.65.1 (Bun 1.4.5) | 0.75s (0.79) | 0.71 ms | 0.47s (0.45) | 0.38 s | 113 MB | 395 MB |
| `playwright-core` 1.65.1 (Node) | 0.84s (0.86) | 0.83 ms | 0.53s (0.51) | 0.45 s | 142 MB | 395 MB |
| `nv-lightpanda` (this repo on Lightpanda, 1 tab) | 0.16s (0.16) | 0.27 ms | 0.11s (0.11) | **<10 ms** | 9 MB | 32 MB |

Measured 2026-12-01 on GitHub-hosted `ubuntu-24.04, image 20261122.23.1` (Intel(R) Xeon(R) 6975P-C — 4 vCPU · Chrome 158.0.8127.36).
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

**Reading the table**: every driver but `nv-shell`, `gorod-shell`, `nv-edge` and `nv-brave` runs the same Google Chrome; on it, nv-serve (0.35s) is ahead of the fastest other driver, gorod (0.47s). `nv-shell`'s lead is partly chrome-headless-shell's, a lighter build; its pair is `gorod-shell` (0.31s), go-rod on the same shell.

## Real-world (public internet, median of 9, same run)

example.com goto → title check: 12 of 12 pass; nv-shell 0.13s, gorod-shell 0.14s, nv-serve 0.24s, gorod 0.28s, nv-brave 0.28s, nv-edge 0.31s, chromiumoxide 0.32s, chromey 0.32s, chromedp 0.42s, puppeteer 0.44s, playwright-bun 0.54s, playwright 0.59s.

GitHub browse (awesome-list scroll + trending click-through): 12 of 12 pass; nv-shell 2.49s, gorod-shell 2.51s, nv-serve 2.67s, gorod 2.72s, puppeteer 2.72s, nv-brave 2.75s, chromedp 2.83s, nv-edge 2.84s, chromiumoxide 2.87s, chromey 2.92s, playwright-bun 2.97s, playwright 3.05s.
navigera's click returns once the new page has settled; the other drivers'
clicks return at once and they then poll the URL, so the browse rows do not
time the same readiness. The example.com check is the title; h1 is read, not checked.
Live pages change between runs, so these are informational, not part of the
correctness gate.

**CDP transport A/B** (same build and run): `--remote-debugging-pipe` (default on Linux/macOS)
vs a DevTools WebSocket port: cold start 0.18s vs 0.18s (medians),
session 0.35s vs 0.38s, within run-to-run noise (the pipe's 3 sessions took 0.35–0.51s): the WebSocket handshake itself is ~10 ms. The pipe is the default for two other reasons:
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
| `navigera` (this repo) | CLI | 14 | 0.41s | 19 ms | 18 ms | 34 KB | 38 ms | 41 KB | 42 ms | ✓ |
| `navigera` on chrome-headless-shell | CLI | 14 | 0.26s | 16 ms | 19 ms | 34 KB | 39 ms | 41 KB | 22 ms | ✓ |
| `navigera`, known steps in `batch` | CLI | 6 | 0.39s | 54 ms | 23 ms | 34 KB | 38 ms | 41 KB | — | ✓ |
| `agent-browser` 0.45.0 (Vercel Labs, Rust) | CLI | 13 | 0.89s | 65 ms | 69 ms | 44 KB | 185 ms | 116 KB | — | ✓ |
| `playwright-cli` 0.1.25 (Microsoft) | CLI | 13 | 7.73s | 620 ms | 284 ms | 51 KB | 358 ms | 144 KB | — | ✓ |
| Playwright MCP 0.0.86 (Microsoft) | MCP | 13 | 4.63s | 360 ms | 42 ms | 51 KB | 119 ms | 144 KB | — | ✓ |
| Chrome DevTools MCP 1.14.0 (Google) | MCP | 13 | 2.82s | 185 ms | 71 ms | 34 KB | 199 ms | 78 KB | — | ✓ |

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
| `navigera` (sessions share one browser) | 333 MB | 465 MB | 642 MB | 44 MB |
| `navigera --own-browser` (a browser each) | 334 MB | 692 MB | 1151 MB | 117 MB |
| `agent-browser` 0.45.0 (Vercel Labs, Rust) | 494 MB | 1256 MB | 2237 MB | 249 MB |
| `playwright-cli` 0.1.25 (Microsoft) | 524 MB | 1300 MB | 2300 MB | 254 MB |
| Playwright MCP 0.0.86 (Microsoft) | 525 MB | 1302 MB | 2319 MB | 256 MB |
| Chrome DevTools MCP 1.14.0 (Google) | 552 MB | 1392 MB | 2490 MB | 277 MB |

**Lightpanda** (experimental) passes the same correctness gate in
0.16s with ~32 MB of browser memory. It has no
rendering engine and one tab, so it is listed apart from the Chrome ranking.
