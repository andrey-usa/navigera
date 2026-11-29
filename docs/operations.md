# Matched operations (one call per op, warm session, median of 10)

Numbers: [bench run 46222912180](https://github.com/andrey-usa/navigera/actions/runs/46222912180).

One CLI process (or one MCP `tools/call`) per op, against a warm session,
on the same fixture page. `goto` re-navigates to the listing; `fill` fills
the search box; `click` clicks Search (client-side filter, no navigation);
`click-submit` clicks the order form's submit, which a script handles (no
navigation); `click-large` clicks a button on a large page (~60,000 elements,
40 open shadow roots; no navigation) that was loaded and clicked once before
(untimed), and `click-large-first` is the same click as the first action on the
freshly loaded page: a cost that grows with the page shows there;
`read-text` reads the heading; `snapshot` is each tool's default
accessibility output; `screenshot` writes a PNG at the tool's own default
viewport (the PNG's size in the cell); `screenshot-720` is the same capture after
the tool's own resize command set a 1280x720 viewport (untimed, undone after), so
every tool captures the same pixels; `form-batch` fills two fields,
clicks submit and reads the status — one call for tools with a batch command,
four calls otherwise. Two rounds of 5 reps: rounds are the outer loop and tools
the inner loop, with the second round in reversed tool order. Each tool runs in
its default output mode (MCP tools over JSON-RPC, their only interface); no tool
is switched into a machine mode. A cell is complete only with all 10 reps and no
round error; a partial cell is shown as `incomplete (n/N)` and left out of the
per-op losses, which rank `screenshot-720`, not the default-viewport row.

Each cell gives the median of the 10 reps (the mean too where it ranks; every
rep's time is in publish.json) and its calls where there were more than one. Chrome answers a
capture on its 60 Hz frame grid, in one frame (~17 ms) or two (~31 ms) by the
moment the request lands, so each rest before a timed call is lengthened by an
offset in [0, 1/60 s), one seeded sequence that every tool shares
(seed 46222912180, in publish.json): every tool meets the same moments. A
screenshot cell adds its one-frame share (reps under 24 ms), and `screenshot-720`
is ranked by its mean, the time expected over the frame grid; the other ops by
the median.

| op | `navigera` (this repo) | `agent-browser` 0.45.0 (Vercel Labs, Rust) | `playwright-cli` 0.1.25 (Microsoft) | Playwright MCP 0.0.86 (Microsoft) | Chrome DevTools MCP 1.14.0 (Google) | `browser-use` 1.0.9 (exec model) | navigera Firefox | Playwright Firefox Node API | Playwright Firefox Bun API | Puppeteer Firefox BiDi API | WebdriverIO Firefox BiDi API | Vibium Firefox API |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `goto` | 22.2 ms | 29.9 ms | 332.5 ms | 87.3 ms | 126.7 ms | 193.7 ms | 30.1 ms | 30.4 ms | 27.4 ms | 29.5 ms | 29.5 ms | 21.5 ms |
| `fill` | 3.6 ms | 4.5 ms | 250.3 ms | 8.9 ms | 224.8 ms | 146.4 ms | 3.3 ms | 7.2 ms | 7.2 ms | 24.8 ms | 13.2 ms | 6.2 ms |
| `click` | 4.5 ms | 4.4 ms | 788.4 ms | 548.2 ms | 240.6 ms | 210.2 ms | 6.9 ms | 35.9 ms | 36.5 ms | 35.3 ms | 58.5 ms | 59.2 ms |
| `click-submit` | 3.4 ms | 3.5 ms | 785.3 ms | 543.5 ms | 229.8 ms | 166.2 ms | 5.1 ms | 32.7 ms | 35.8 ms | 20.0 ms | 57.3 ms | 57.5 ms |
| `read-text` | 1.1 ms | 1.8 ms | 740.2 ms | 503.3 ms | 203.5 ms | 128.0 ms | 1.4 ms | 1.3 ms | 1.1 ms | 1.1 ms | 1.6 ms | 1.0 ms |
| `snapshot` | 5.1 ms | 24.7 ms | 261.5 ms | 23.0 ms | 21.9 ms | 161.7 ms | 10.5 ms | 61.8 ms | 54.0 ms | not run: Puppeteer BiDi has no accessibility snapshot API | not run: WebdriverIO has no Firefox accessibility snapshot API | 8.9 ms |
| `screenshot` | 30.9 ms (1440x813, 57 KB, one frame 0/10) | 31.6 ms (1280x633, 30 KB, one frame 1/10) | 270.2 ms (1280x720, 32 KB, one frame 0/10) | 29.8 ms (1280x720, 32 KB, one frame 1/10) | 47.5 ms (1905x2053, 157 KB, one frame 0/10) | 156.7 ms (780x437/780x493, 21 KB, one frame 0/10) | 10.2 ms (1366x682, 47 KB, one frame 10/10) | 21.1 ms (1440x900, 63 KB, one frame 10/10) | 20.6 ms (1440x900, 63 KB, one frame 10/10) | 13.1 ms (1440x900, 63 KB, one frame 10/10) | 13.0 ms (1440x814, 56 KB, one frame 10/10) | 11.3 ms (1366x682, 47 KB, one frame 10/10) |
| `screenshot-720` | 20.3 ms, mean 19.3 (1280x720, 49 KB, one frame 10/10) | 21.4 ms, mean 22.2 (1280x720, 32 KB, one frame 9/10) | 267.2 ms, mean 267.4 (1280x720, 32 KB, one frame 0/10) | 23.8 ms, mean 26.4 (1280x720, 32 KB, one frame 5/10) | 16.1 ms, mean 18.8 (1280x720, 49 KB, one frame 7/10) | 156.2 ms, mean 157.5 (1280x720, 33 KB, one frame 0/10) | 10.9 ms, mean 10.7 (1280x720, 48 KB, one frame 10/10) | 17.5 ms, mean 19.9 (1280x720, 48 KB, one frame 8/10) | 16.6 ms, mean 19.1 (1280x720, 48 KB, one frame 8/10) | 10.4 ms, mean 10.4 (1280x720, 48 KB, one frame 10/10) | 11.2 ms, mean 11.3 (1280x720, 48 KB, one frame 10/10) | 11.5 ms, mean 11.6 (1280x720, 48 KB, one frame 10/10) |
| `form-batch` | 19.6 ms | 18.2 ms | 2015.8 ms (4 calls) | 1076.2 ms (4 calls) | 863.7 ms (4 calls) | 184.3 ms | 8.1 ms | 64.2 ms (4 calls) | 63.0 ms (4 calls) | 59.9 ms (4 calls) | 78.8 ms (4 calls) | 67.1 ms (4 calls) |
| `click-large` | 32.5 ms | 54.3 ms | 2013.1 ms | 1734.1 ms | 307.0 ms | 12346.9 ms | 7.0 ms | 69.3 ms | 70.0 ms | 20.4 ms | 60.6 ms | 58.8 ms |
| `click-large-first` | 47.3 ms | 70.5 ms | 2237.6 ms | 1813.0 ms | 321.9 ms | 12848.5 ms | 9.6 ms | 126.8 ms | 115.4 ms | 30.5 ms | 63.8 ms | 61.4 ms |

The KB in a screenshot cell is the median PNG file size over its reps (1 KB =
1,024 bytes): a tool may trade bytes for time, a faster encoding writing a larger file.

Firefox API arms use persistent library sessions, with the JSON-line control pipe
included in wall time. They are not CLI-per-op timings. Playwright Node/Bun use
its bundled patched Firefox; Puppeteer/WebdriverIO use the runner Firefox;
Vibium uses its managed Firefox. Browser builds are recorded in publish.json.
Puppeteer disables its extra bounding-box stability wait on static fixtures;
visibility/enabled checks remain. API form-batch has four calls in one request.

Snapshot outputs differ in form (each tool's default tree), so that row compares
call latency, not equivalent work. The browser-use snapshot comes from its
documented raw `cdp()` route; it has no built-in snapshot command. Per-call time
includes process start (CLI) or JSON-RPC (MCP) and the daemon hop. An `incomplete
(n/N)` cell has only n of the 10 expected reps; its median is partial evidence.
