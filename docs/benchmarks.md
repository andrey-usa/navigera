# Benchmarks

Numbers: [bench run 50639590029](https://github.com/andrey-usa/navigera/actions/runs/50639590029).

Same scripted session (launch → goto listing → title/count/extract evals →
fill+click filter → visible-count eval → screenshot → new tab → goto detail →
title/row-count evals → close) driven against the same headless browser by
each driver. Fixtures are deterministic and local (500-card listing,
1000-row detail). navigera is the static Linux binary the releases ship.
Reps are interleaved across contenders.

| contender | session wall, best (median) of 3 | warm eval mean (200×) | cold start, median (best) of 15 | driver CPU (own) | driver peak RSS (own) | browser memory (PSS) |
|---|---|---|---|---|---|---|
| `nv-shell` (this repo on chrome-headless-shell) | **0.22s** (0.22) | 0.17 ms | **0.06s** (0.05) | **<10 ms** | **8 MB** | 211 MB |
| `gorod-shell` (go-rod 0.116.2, Go, on chrome-headless-shell) | 0.31s (0.31) | **0.16 ms** | 0.07s (0.06) | **<10 ms** | 12 MB | 248 MB |
| `nv-serve` (this repo on Chrome) | 0.36s (0.39) | 0.18 ms | 0.17s (0.16) | **<10 ms** | **8 MB** | 339 MB |
| `nv-brave` (this repo on Brave) | 0.39s (0.39) | 0.31 ms | 0.19s (0.18) | **<10 ms** | **8 MB** | 606 MB |
| `nv-edge` (this repo on Edge) | 0.43s (0.43) | 0.28 ms | 0.21s (0.20) | **<10 ms** | **8 MB** | 755 MB |
| `gorod` (go-rod 0.116.2, Go) | 0.49s (0.50) | 0.18 ms | 0.19s (0.18) | **30 ms** | 19 MB | 393 MB |
| `chromiumoxide` 0.9.1 (Rust) | 0.51s (0.51) | 0.29 ms | 0.25s (0.22) | **<10 ms** | 9 MB | 444 MB |
| `puppeteer-core` 26.3.0 (Node) | 0.57s (0.61) | 0.43 ms | 0.35s (0.34) | 0.24 s | 81 MB | 369 MB |
| `chromedp` 0.24.0 (Go) | 0.59s (0.60) | 0.23 ms | 0.31s (0.25) | **10 ms** | **8 MB** | 439 MB |
| `chromey` 3.0.0 (Rust, maintained chromiumoxide fork) | 0.69s (0.73) | 0.40 ms | 0.24s (0.22) | **30 ms** | 21 MB | 444 MB |
| `playwright-core` 1.66.1 (Bun 1.5.0) | 0.74s (0.74) | 0.67 ms | 0.43s (0.42) | 0.34 s | 99 MB | 401 MB |
| `playwright-core` 1.66.1 (Node) | 0.80s (0.86) | 0.76 ms | 0.51s (0.49) | 0.40 s | 140 MB | 395 MB |
| `nv-lightpanda` (this repo on Lightpanda, 1 tab) | 0.16s (0.16) | 0.29 ms | 0.11s (0.11) | **<10 ms** | 9 MB | 34 MB |

Measured 2026-12-20 on GitHub-hosted `ubuntu-24.04, image 20261129.29.1` (Intel(R) Xeon(R) 6975P-C — 4 vCPU · Chrome 158.0.8127.88).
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

**Reading the table**: every driver but `nv-shell`, `gorod-shell`, `nv-edge` and `nv-brave` runs the same Google Chrome; on it, nv-serve (0.36s) is ahead of the fastest other driver, gorod (0.49s). `nv-shell`'s lead is partly chrome-headless-shell's, a lighter build; its pair is `gorod-shell` (0.31s), go-rod on the same shell.

## Real-world (public internet, median of 9, same run)

example.com goto → title check: 12 of 12 pass; nv-shell 0.13s, gorod-shell 0.14s, nv-serve 0.24s, gorod 0.27s, nv-brave 0.27s, nv-edge 0.30s, chromiumoxide 0.30s, chromey 0.30s, chromedp 0.41s, puppeteer 0.43s, playwright-bun 0.51s, playwright 0.58s.

GitHub browse (awesome-list scroll + trending click-through): 12 of 12 pass; gorod-shell 2.55s, nv-shell 2.67s, gorod 2.80s, puppeteer 2.83s, nv-brave 2.90s, nv-serve 2.93s, chromedp 2.97s, nv-edge 3.05s, chromey 3.12s, chromiumoxide 3.12s, playwright-bun 3.12s, playwright 3.24s.
navigera's click returns once the new page has settled; the other drivers'
clicks return at once and they then poll the URL, so the browse rows do not
time the same readiness. The example.com check is the title; h1 is read, not checked.
Live pages change between runs, so these are informational, not part of the
correctness gate.

**CDP transport A/B** (same build and run): `--remote-debugging-pipe` (default on Linux/macOS)
vs a DevTools WebSocket port: cold start 0.17s vs 0.17s (medians),
session 0.36s vs 0.39s, within run-to-run noise (the pipe's 3 sessions took 0.36–0.48s): the WebSocket handshake itself is ~10 ms. The pipe is the default for two other reasons:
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
| `navigera` (this repo) | CLI | 14 | 0.39s | 17 ms | 15 ms | 34 KB | 23 ms | 41 KB | 61 ms | ✓ |
| `navigera` on chrome-headless-shell | CLI | 14 | 0.26s | 15 ms | 12 ms | 34 KB | 23 ms | 41 KB | 23 ms | ✓ |
| `navigera`, known steps in `batch` | CLI | 6 | 0.42s | 58 ms | 15 ms | 34 KB | 23 ms | 41 KB | — | ✓ |
| `agent-browser` 0.45.0 (Vercel Labs, Rust) | CLI | 13 | 0.86s | 63 ms | 74 ms | 44 KB | 210 ms | 116 KB | — | ✓ |
| `playwright-cli` 0.1.27 (Microsoft) | CLI | 13 | 7.82s | 627 ms | 283 ms | 51 KB | 350 ms | 144 KB | — | ✓ |
| Playwright MCP 0.0.88 (Microsoft) | MCP | 13 | 4.57s | 355 ms | 36 ms | 51 KB | 99 ms | 144 KB | — | ✓ |
| Chrome DevTools MCP 1.17.0 (Google) | MCP | 13 | 2.89s | 204 ms | 63 ms | 34 KB | 185 ms | 78 KB | — | ✓ |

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
| `navigera` (sessions share one browser) | 333 MB | 463 MB | 638 MB | 44 MB |
| `navigera --own-browser` (a browser each) | 331 MB | 692 MB | 1145 MB | 116 MB |
| `agent-browser` 0.45.0 (Vercel Labs, Rust) | 494 MB | 1256 MB | 2235 MB | 249 MB |
| `playwright-cli` 0.1.27 (Microsoft) | 522 MB | 1294 MB | 2290 MB | 253 MB |
| Playwright MCP 0.0.88 (Microsoft) | 522 MB | 1294 MB | 2300 MB | 254 MB |
| Chrome DevTools MCP 1.17.0 (Google) | 541 MB | 1354 MB | 2417 MB | 268 MB |

**Lightpanda** (experimental) passes the same correctness gate in
0.16s with ~34 MB of browser memory. It has no
rendering engine and one tab, so it is listed apart from the Chrome ranking.
