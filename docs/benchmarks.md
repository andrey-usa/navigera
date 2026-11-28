# Benchmarks

Numbers: [bench run 46123280668](https://github.com/andrey-usa/navigera/actions/runs/46123280668).

Same scripted session (launch → goto listing → title/count/extract evals →
fill+click filter → visible-count eval → screenshot → new tab → goto detail →
title/row-count evals → close) driven against the same headless browser by
each driver. Fixtures are deterministic and local (500-card listing,
1000-row detail). navigera is the static Linux binary the releases ship.
Reps are interleaved across contenders.

| contender | session wall, best (median) of 3 | warm eval mean (200×) | cold start, median (best) of 15 | driver CPU (own) | driver peak RSS (own) | browser memory (PSS) |
|---|---|---|---|---|---|---|
| `nv-shell` (this repo on chrome-headless-shell) | **0.26s** (0.27) | 0.29 ms | **0.08s** (0.07) | **<10 ms** | **8 MB** | 215 MB |
| `gorod-shell` (go-rod 0.116.2, Go, on chrome-headless-shell) | 0.36s (0.36) | **0.28 ms** | 0.09s (0.08) | **10 ms** | 12 MB | 248 MB |
| `nv-serve` (this repo on Chrome) | 0.44s (0.46) | 0.37 ms | 0.21s (0.19) | **<10 ms** | **8 MB** | 358 MB |
| `nv-brave` (this repo on Brave) | 0.47s (0.47) | 0.31 ms | 0.24s (0.23) | **<10 ms** | **8 MB** | 611 MB |
| `nv-edge` (this repo on Edge) | 0.52s (0.53) | 0.33 ms | 0.27s (0.27) | **<10 ms** | **8 MB** | 659 MB |
| `gorod` (go-rod 0.116.2, Go) | 0.57s (0.69) | 0.33 ms | 0.24s (0.22) | **10 ms** | 12 MB | 395 MB |
| `chromiumoxide` 0.9.1 (Rust) | 0.67s (0.67) | 0.56 ms | 0.30s (0.26) | **10 ms** | 9 MB | 417 MB |
| `puppeteer-core` 25.19.0 (Node) | 0.72s (0.74) | 0.39 ms | 0.43s (0.42) | 0.27 s | 81 MB | 333 MB |
| `chromedp` 0.24.0 (Go) | 0.75s (0.79) | 0.35 ms | 0.39s (0.35) | **30 ms** | **8 MB** | 423 MB |
| `chromey` 3.0.0 (Rust, maintained chromiumoxide fork) | 0.81s (0.83) | 0.52 ms | 0.29s (0.26) | **40 ms** | 22 MB | 443 MB |
| `playwright-core` 1.65.1 (Bun 1.4.5) | 0.89s (0.91) | 0.78 ms | 0.53s (0.51) | 0.40 s | 111 MB | 395 MB |
| `playwright-core` 1.65.1 (Node) | 0.96s (0.97) | 0.88 ms | 0.58s (0.57) | 0.48 s | 142 MB | 380 MB |
| `nv-lightpanda` (this repo on Lightpanda, 1 tab) | 0.17s (0.17) | 0.31 ms | 0.11s (0.11) | **<10 ms** | 9 MB | 14 MB |

Measured 2026-11-28 on GitHub-hosted `ubuntu-24.04, image 20261122.23.1` (AMD EPYC 9V74 80-Core Processor — 4 vCPU · Chrome 158.0.8127.36).
Every driver produced byte-identical extracted data and counts (the
correctness gate). Session wall is the best of N, the median in brackets;
cold start and the live-site rows rank by the median, the best run in brackets.
The ladder reruns weekly ([`bench.yml`](https://github.com/andrey-usa/navigera/blob/master/.github/workflows/bench.yml)) against
the latest contender releases; runners vary, so compare rows within one run.

**How driver CPU/RSS are measured.** Each driver's *own* `utime+stime`,
read from its zombie's `/proc/<pid>/stat` before reaping (`waitid` with
`WNOWAIT`), and its own VmHWM; the kernel's 10 ms ticks make anything under
~50 ms a tie (`wait4` would add in every reaped child, the artifact earlier
versions of this table reported). Browser memory is the whole process tree,
sampled as summed PSS every 250 ms (shared pages counted once); the median
of the reps' peaks, since one short session's peak is caught or missed by phase.

**Reading the table**: every driver but `nv-shell`, `gorod-shell`, `nv-edge` and `nv-brave` runs the same Google Chrome; on it, nv-serve (0.44s) is ahead of the fastest other driver, gorod (0.57s). `nv-shell`'s lead is partly chrome-headless-shell's, a lighter build; its pair is `gorod-shell` (0.36s), go-rod on the same shell.

## Real-world (public internet, median of 9, same run)

example.com goto → title check: 12 of 12 pass; nv-shell 0.16s, gorod-shell 0.17s, nv-serve 0.28s, gorod 0.32s, nv-brave 0.32s, chromey 0.35s, nv-edge 0.36s, chromiumoxide 0.37s, chromedp 0.48s, puppeteer 0.51s, playwright-bun 0.60s, playwright 0.67s.

GitHub browse (awesome-list scroll + trending click-through): 12 of 12 pass; gorod-shell 2.75s, nv-shell 2.77s, nv-serve 2.97s, gorod 2.99s, puppeteer 3.04s, nv-brave 3.07s, chromiumoxide 3.15s, nv-edge 3.20s, chromey 3.21s, chromedp 3.30s, playwright-bun 3.30s, playwright 3.45s.
navigera's click returns once the new page has settled; the other drivers'
clicks return at once and they then poll the URL, so the browse rows do not
time the same readiness. The example.com check is the title; h1 is read, not checked.
Live pages change between runs, so these are informational, not part of the
correctness gate.

**CDP transport A/B** (same build and run): `--remote-debugging-pipe` (default on Linux/macOS)
vs a DevTools WebSocket port: cold start 0.21s vs 0.21s (medians),
session 0.44s vs 0.44s. No speed difference: the WebSocket handshake itself is ~10 ms. The pipe is the default for two other reasons:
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
| `navigera` (this repo) | CLI | 14 | 0.48s | 22 ms | 25 ms | 34 KB | 46 ms | 41 KB | 56 ms | ✓ |
| `navigera` on chrome-headless-shell | CLI | 14 | 0.32s | 19 ms | 22 ms | 34 KB | 46 ms | 41 KB | 27 ms | ✓ |
| `navigera`, known steps in `batch` | CLI | 6 | 0.48s | 66 ms | 24 ms | 34 KB | 46 ms | 41 KB | — | ✓ |
| `agent-browser` 0.45.0 (Vercel Labs, Rust) | CLI | 13 | 1.23s | 93 ms | 80 ms | 44 KB | 229 ms | 116 KB | — | ✓ |
| `playwright-cli` 0.1.25 (Microsoft) | CLI | 13 | 8.31s | 665 ms | 322 ms | 51 KB | 404 ms | 144 KB | — | ✓ |
| Playwright MCP 0.0.86 (Microsoft) | MCP | 13 | 4.85s | 375 ms | 51 ms | 51 KB | 133 ms | 144 KB | — | ✓ |
| Chrome DevTools MCP 1.14.0 (Google) | MCP | 13 | 3.00s | 191 ms | 87 ms | 34 KB | 233 ms | 78 KB | — | ✓ |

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
| `navigera` (sessions share one browser) | 333 MB | 468 MB | 642 MB | 44 MB |
| `navigera --own-browser` (a browser each) | 330 MB | 692 MB | 1159 MB | 118 MB |
| `agent-browser` 0.45.0 (Vercel Labs, Rust) | 493 MB | 1264 MB | 2238 MB | 249 MB |
| `playwright-cli` 0.1.25 (Microsoft) | 523 MB | 1293 MB | 2295 MB | 253 MB |
| Playwright MCP 0.0.86 (Microsoft) | 524 MB | 1298 MB | 2313 MB | 256 MB |
| Chrome DevTools MCP 1.14.0 (Google) | 552 MB | 1397 MB | 2486 MB | 276 MB |

**Lightpanda** (experimental) passes the same correctness gate in
0.17s with ~14 MB of browser memory. It has no
rendering engine and one tab, so it is listed apart from the Chrome ranking.
