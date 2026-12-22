# Matched operations (one call per op, warm session, median of 10)

Numbers: [bench run 50994580658](https://github.com/andrey-usa/navigera/actions/runs/50994580658).

One CLI process (or one MCP `tools/call`) per op, against a warm session,
on the same fixture page. `goto` re-navigates to the listing as the round's
first op after the launch, and `goto-later` is the same goto as the round's
last op, after every other op (the same rest offsets); `fill` fills the search box; `click` clicks Search (client-side filter, no navigation);
`click-first` is the same click as the first click on a freshly loaded listing,
after the tool's own fill (untimed);
`click-submit` clicks the order form's submit, which a script handles (no
navigation); `click-large` clicks a button on a large page (~60,000 elements,
40 open shadow roots; no navigation) that was loaded and clicked once before
(untimed), and `click-large-first` is the same click as the first action on the
freshly loaded page: a cost that grows with the page shows there;
`read-text` reads the heading; `snapshot` is each tool's default
accessibility output, of the page after its status line changed (written
untimed before each rep), and `snapshot-first` the same read as the first on a
freshly loaded listing (goto untimed, a URL of its own each rep, so it is never
the page the last read read), `snapshot-again` the second read of it
before any action (goto and first read untimed); `click-after-read` is
click-submit's click after the tool's own snapshot (untimed), an agent's
read-then-act, and `click-other` a click after a read whose last click was on
another button (two buttons under one handler on their parent, the same listing
otherwise);
`screenshot` writes a PNG at the tool's own default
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
(seed 50994580658, in publish.json): every tool meets the same moments. A
screenshot cell adds its one-frame share (reps under 24 ms), and `screenshot-720`
is ranked by its mean, the time expected over the frame grid; the other ops by
the median.

| op | `navigera` (this repo) | `agent-browser` 0.45.0 (Vercel Labs, Rust) | `playwright-cli` 0.1.27 (Microsoft) | Playwright MCP 0.0.88 (Microsoft) | Chrome DevTools MCP 1.17.0 (Google) | `browser-use` 1.0.12 (exec model) | navigera Firefox | navigera Firefox (Vibium build) | Playwright Firefox Node API | Playwright Firefox Bun API | Puppeteer Firefox BiDi API | WebdriverIO Firefox BiDi API | Vibium Firefox API |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `goto` (first after launch) | 24.8 ms | 44.2 ms | 391.2 ms | 104.4 ms | 136.1 ms | 173.6 ms | 24.3 ms | 51.0 ms | 43.3 ms | 29.0 ms | 31.8 ms | 37.5 ms | 30.0 ms |
| `fill` | 3.7 ms | 6.7 ms | 289.2 ms | 9.0 ms | 224.4 ms | 173.1 ms | 7.0 ms | 3.6 ms | 8.4 ms | 8.6 ms | 40.1 ms | 23.7 ms | 8.9 ms |
| `click` | 6.8 ms | 6.8 ms | 823.7 ms | 551.0 ms | 240.4 ms | 255.1 ms | 8.7 ms | 9.7 ms | 36.0 ms | 41.2 ms | 43.7 ms | 62.0 ms | 62.7 ms |
| `click-submit` | 5.1 ms | 5.3 ms | 825.4 ms | 542.0 ms | 233.7 ms | 194.5 ms | 6.6 ms | 7.0 ms | 33.5 ms | 33.3 ms | 18.1 ms | 60.7 ms | 59.6 ms |
| `read-text` | 1.6 ms | 2.6 ms | 784.9 ms | 502.9 ms | 204.4 ms | 152.8 ms | 1.5 ms | 1.8 ms | 0.9 ms | 1.0 ms | 0.9 ms | 1.4 ms | 1.0 ms |
| `snapshot` | 4.5 ms | 32.4 ms | 310.1 ms | 25.9 ms | 28.0 ms | 193.6 ms | 12.5 ms | 12.7 ms | 65.9 ms | 73.4 ms | not run: Puppeteer BiDi has no accessibility snapshot API | not run: WebdriverIO has no Firefox accessibility snapshot API | 12.7 ms |
| `screenshot` | 30.7 ms (1440x813, 57 KB, one frame 1/10) | 32.5 ms (1280x633, 30 KB, one frame 0/10) | 308.6 ms (1280x720, 32 KB, one frame 0/10) | 31.1 ms (1280x720, 32 KB, one frame 0/10) | 63.3 ms (1905x2053, 157 KB, one frame 0/10) | 190.8 ms (780x437/780x493, 22 KB, one frame 0/10) | 13.8 ms (1366x682, 47 KB, one frame 9/10) | 13.9 ms (1366x682, 47 KB, one frame 10/10) | 26.1 ms (1440x900, 62 KB, one frame 0/10) | 26.5 ms (1440x900, 62 KB, one frame 0/10) | 17.0 ms (1440x900, 63 KB, one frame 10/10) | 17.0 ms (1440x814, 56 KB, one frame 10/10) | 14.3 ms (1366x682, 47 KB, one frame 10/10) |
| `screenshot-720` | 20.6 ms, mean 21.2 (1280x720, 49 KB, one frame 7/10) | 32.7 ms, mean 32.2 (1280x720, 32 KB, one frame 1/10) | 317.1 ms, mean 316.9 (1280x720, 32 KB, one frame 0/10) | 33.8 ms, mean 33.1 (1280x720, 32 KB, one frame 0/10) | 23.7 ms, mean 24.5 (1280x720, 48 KB, one frame 5/10) | 182.7 ms, mean 183.3 (1280x720, 33 KB, one frame 0/10) | 14.1 ms, mean 14.2 (1280x720, 47 KB, one frame 10/10) | 14.1 ms, mean 14.2 (1280x720, 47 KB, one frame 10/10) | 22.7 ms, mean 25.1 (1280x720, 47 KB, one frame 6/10) | 22.4 ms, mean 24.5 (1280x720, 47 KB, one frame 6/10) | 14.0 ms, mean 16.1 (1280x720, 48 KB, one frame 9/10) | 14.3 ms, mean 16.5 (1280x720, 48 KB, one frame 9/10) | 15.5 ms, mean 15.8 (1280x720, 47 KB, one frame 10/10) |
| `form-batch` | 11.2 ms | 28.6 ms | 2202.7 ms (4 calls) | 1079.4 ms (4 calls) | 886.2 ms (4 calls) | 226.2 ms | 9.2 ms | 9.8 ms | 67.7 ms (4 calls) | 70.3 ms (4 calls) | 67.2 ms (4 calls) | 83.3 ms (4 calls) | 69.7 ms (4 calls) |
| `click-first` | 8.3 ms | 9.5 ms | 847.7 ms | 559.0 ms | 239.9 ms | 253.1 ms | 10.4 ms | 11.3 ms | 38.6 ms | 38.0 ms | 25.9 ms | 62.6 ms | 62.6 ms |
| `snapshot-first` | 15.3 ms | 58.3 ms | 325.7 ms | 40.5 ms | 62.5 ms | 252.6 ms | 19.6 ms | 21.1 ms | 128.7 ms | 129.3 ms | not run: Puppeteer BiDi has no accessibility snapshot API | not run: WebdriverIO has no Firefox accessibility snapshot API | 13.3 ms |
| `snapshot-again` | 4.5 ms | 61.1 ms | 326.5 ms | 34.4 ms | 58.3 ms | 256.4 ms | 14.4 ms | 14.7 ms | 111.5 ms | 115.0 ms | not run: Puppeteer BiDi has no accessibility snapshot API | not run: WebdriverIO has no Firefox accessibility snapshot API | 11.1 ms |
| `click-after-read` | 8.7 ms | 6.2 ms | 840.1 ms | 554.6 ms | 234.3 ms | 256.1 ms | 6.9 ms | 7.6 ms | 26.2 ms | 25.8 ms | not run: Puppeteer BiDi has no accessibility snapshot API, so no read before the click | not run: WebdriverIO has no Firefox accessibility snapshot API, so no read before the click | 59.9 ms |
| `click-other` | 8.5 ms | 6.7 ms | 841.0 ms | 550.8 ms | 231.4 ms | 254.2 ms | 7.2 ms | 7.2 ms | 26.8 ms | 26.4 ms | not run: Puppeteer BiDi has no accessibility snapshot API, so no read before the click | not run: WebdriverIO has no Firefox accessibility snapshot API, so no read before the click | 60.0 ms |
| `click-large` | 64.2 ms | 100.5 ms | 2217.5 ms | 1894.4 ms | 338.2 ms | 19130.9 ms | 9.8 ms | 11.5 ms | 79.2 ms | 84.3 ms | 27.9 ms | 64.4 ms | 64.7 ms |
| `click-large-first` | 78.1 ms | 101.1 ms | 2448.9 ms | 1999.3 ms | 352.6 ms | 19690.5 ms | 12.4 ms | 15.2 ms | 138.7 ms | 136.9 ms | 39.5 ms | 68.6 ms | 67.2 ms |
| `goto-later` (later in the session) | 27.5 ms | 40.1 ms | 386.8 ms | 94.9 ms | 133.6 ms | 189.3 ms | 18.7 ms | 18.2 ms | 22.8 ms | 21.6 ms | 22.9 ms | 18.6 ms | 20.1 ms |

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
