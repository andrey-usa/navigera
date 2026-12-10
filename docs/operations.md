# Matched operations (one call per op, warm session, median of 10)

Numbers: [bench run 46640916395](https://github.com/andrey-usa/navigera/actions/runs/46640916395).

One CLI process (or one MCP `tools/call`) per op, against a warm session,
on the same fixture page. `goto` re-navigates to the listing; `fill` fills
the search box; `click` clicks Search (client-side filter, no navigation);
`click-first` is the same click as the first click on a freshly loaded listing,
after the tool's own fill (untimed);
`click-submit` clicks the order form's submit, which a script handles (no
navigation); `click-large` clicks a button on a large page (~60,000 elements,
40 open shadow roots; no navigation) that was loaded and clicked once before
(untimed), and `click-large-first` is the same click as the first action on the
freshly loaded page: a cost that grows with the page shows there;
`read-text` reads the heading; `snapshot` is each tool's default
accessibility output, and `snapshot-first` the same read as the first on a
freshly loaded listing (goto untimed); `screenshot` writes a PNG at the tool's own default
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
(seed 46640916395, in publish.json): every tool meets the same moments. A
screenshot cell adds its one-frame share (reps under 24 ms), and `screenshot-720`
is ranked by its mean, the time expected over the frame grid; the other ops by
the median.

| op | `navigera` (this repo) | `agent-browser` 0.45.0 (Vercel Labs, Rust) | `playwright-cli` 0.1.25 (Microsoft) | Playwright MCP 0.0.86 (Microsoft) | Chrome DevTools MCP 1.14.0 (Google) | `browser-use` 1.0.9 (exec model) | navigera Firefox | navigera Firefox (Vibium build) | Playwright Firefox Node API | Playwright Firefox Bun API | Puppeteer Firefox BiDi API | WebdriverIO Firefox BiDi API | Vibium Firefox API |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `goto` | 19.8 ms | 34.1 ms | 349.7 ms | 93.9 ms | 132.3 ms | 459.8 ms | 38.4 ms | 43.0 ms | 27.4 ms | 31.4 ms | 40.5 ms | 27.1 ms | 42.8 ms |
| `fill` | 4.2 ms | 7.0 ms | 265.3 ms | 11.5 ms | 233.8 ms | 157.4 ms | 4.0 ms | 4.1 ms | 9.4 ms | 10.2 ms | 26.9 ms | 14.4 ms | 9.9 ms |
| `click` | 6.4 ms | 6.7 ms | 808.8 ms | 557.3 ms | 240.4 ms | 232.3 ms | 10.0 ms | 10.0 ms | 41.3 ms | 44.2 ms | 39.3 ms | 63.9 ms | 63.0 ms |
| `click-submit` | 5.2 ms | 5.5 ms | 805.1 ms | 547.0 ms | 234.2 ms | 184.2 ms | 7.9 ms | 8.1 ms | 40.5 ms | 42.0 ms | 26.6 ms | 60.9 ms | 60.8 ms |
| `read-text` | 1.2 ms | 2.1 ms | 753.5 ms | 504.1 ms | 205.5 ms | 139.4 ms | 1.4 ms | 1.5 ms | 1.0 ms | 0.9 ms | 1.1 ms | 1.6 ms | 1.2 ms |
| `snapshot` | 5.2 ms | 28.3 ms | 277.0 ms | 25.1 ms | 24.9 ms | 182.2 ms | 12.9 ms | 13.0 ms | 62.5 ms | 57.7 ms | not run: Puppeteer BiDi has no accessibility snapshot API | not run: WebdriverIO has no Firefox accessibility snapshot API | 9.2 ms |
| `screenshot` | 30.7 ms (1440x813, 57 KB, one frame 1/10) | 31.0 ms (1280x633, 30 KB, one frame 1/10) | 284.6 ms (1280x720, 32 KB, one frame 0/10) | 29.8 ms (1280x720, 32 KB, one frame 0/10) | 50.4 ms (1905x2053, 157 KB, one frame 0/10) | 165.6 ms (780x437/780x493, 21 KB, one frame 0/10) | 10.9 ms (1366x682, 47 KB, one frame 10/10) | 11.1 ms (1366x682, 47 KB, one frame 10/10) | 22.8 ms (1440x900, 63 KB, one frame 6/10) | 22.3 ms (1440x900, 63 KB, one frame 8/10) | 14.2 ms (1440x900, 63 KB, one frame 10/10) | 14.6 ms (1440x814, 56 KB, one frame 10/10) | 12.2 ms (1366x682, 47 KB, one frame 10/10) |
| `screenshot-720` | 20.4 ms, mean 21.6 (1280x720, 49 KB, one frame 6/10) | 26.9 ms, mean 27.6 (1280x720, 32 KB, one frame 4/10) | 280.6 ms, mean 280.2 (1280x720, 32 KB, one frame 0/10) | 31.7 ms, mean 33.0 (1280x720, 32 KB, one frame 0/10) | 23.5 ms, mean 23.9 (1280x720, 49 KB, one frame 5/10) | 169.4 ms, mean 170.0 (1280x720, 33 KB, one frame 0/10) | 12.6 ms, mean 12.6 (1280x720, 48 KB, one frame 10/10) | 12.9 ms, mean 13.0 (1280x720, 48 KB, one frame 10/10) | 21.5 ms, mean 23.7 (1280x720, 48 KB, one frame 8/10) | 22.7 ms, mean 23.8 (1280x720, 48 KB, one frame 7/10) | 12.4 ms, mean 13.0 (1280x720, 48 KB, one frame 10/10) | 13.4 ms, mean 14.9 (1280x720, 48 KB, one frame 9/10) | 13.6 ms, mean 13.9 (1280x720, 48 KB, one frame 10/10) |
| `form-batch` | 25.2 ms | 25.0 ms | 2080.2 ms (4 calls) | 1085.8 ms (4 calls) | 896.9 ms (4 calls) | 205.9 ms | 10.8 ms | 10.4 ms | 72.3 ms (4 calls) | 67.5 ms (4 calls) | 63.0 ms (4 calls) | 84.6 ms (4 calls) | 72.1 ms (4 calls) |
| `click-first` | 8.7 ms | 9.4 ms | 803.8 ms | 555.5 ms | 241.9 ms | 230.5 ms | 10.7 ms | 10.9 ms | 36.8 ms | 36.2 ms | 25.5 ms | 64.1 ms | 64.1 ms |
| `snapshot-first` | 20.5 ms | 51.4 ms | 301.6 ms | 43.5 ms | 53.0 ms | 229.6 ms | 23.6 ms | 23.5 ms | 112.0 ms | 112.8 ms | not run: Puppeteer BiDi has no accessibility snapshot API | not run: WebdriverIO has no Firefox accessibility snapshot API | 12.1 ms |
| `click-large` | 47.2 ms | 82.8 ms | 2201.6 ms | 1962.3 ms | 314.5 ms | 15292.2 ms | 12.6 ms | 12.6 ms | 79.5 ms | 76.9 ms | 27.6 ms | 67.3 ms | 66.0 ms |
| `click-large-first` | 63.8 ms | 88.2 ms | 2293.6 ms | 2046.8 ms | 334.1 ms | 15533.4 ms | 15.2 ms | 14.2 ms | 125.1 ms | 122.6 ms | 38.8 ms | 71.0 ms | 67.2 ms |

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

On Firefox navigera's `snapshot` trails Vibium's (12.9 against 9.2 ms; first on a
page 23.6 against 12.1). navigera reads the page with a script in the page, and
Firefox warms that script anew in each document: its first read of a page costs
6-8 ms more there, while Vibium's own reader pays about 3 (CI run 48404796789).
Defining navigera's reader as the page loads did not shorten it (run 48570589999).
The rest of the gap is navigera's own work on the tree, outside the page.
