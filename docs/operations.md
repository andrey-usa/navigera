# Matched operations (one call per op, warm session, median of 10)

Numbers: [bench run 50639590029](https://github.com/andrey-usa/navigera/actions/runs/50639590029).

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
read-then-act; `screenshot` writes a PNG at the tool's own default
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
(seed 50639590029, in publish.json): every tool meets the same moments. A
screenshot cell adds its one-frame share (reps under 24 ms), and `screenshot-720`
is ranked by its mean, the time expected over the frame grid; the other ops by
the median.

| op | `navigera` (this repo) | `agent-browser` 0.45.0 (Vercel Labs, Rust) | `playwright-cli` 0.1.27 (Microsoft) | Playwright MCP 0.0.88 (Microsoft) | Chrome DevTools MCP 1.17.0 (Google) | `browser-use` 1.0.12 (exec model) | navigera Firefox | navigera Firefox (Vibium build) | Playwright Firefox Node API | Playwright Firefox Bun API | Puppeteer Firefox BiDi API | WebdriverIO Firefox BiDi API | Vibium Firefox API |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `goto` (first after launch) | 20.0 ms | 37.4 ms | 347.4 ms | 91.6 ms | 130.5 ms | 326.7 ms | 42.7 ms | 49.2 ms | 31.7 ms | 32.5 ms | 33.1 ms | 37.2 ms | 28.6 ms |
| `fill` | 3.9 ms | 6.5 ms | 269.4 ms | 9.9 ms | 226.4 ms | 163.1 ms | 3.7 ms | 3.7 ms | 9.1 ms | 9.2 ms | 24.1 ms | 14.8 ms | 12.2 ms |
| `click` | 6.6 ms | 6.7 ms | 803.2 ms | 548.1 ms | 238.0 ms | 235.9 ms | 10.0 ms | 10.1 ms | 39.9 ms | 37.2 ms | 38.0 ms | 62.9 ms | 63.3 ms |
| `click-submit` | 5.2 ms | 5.5 ms | 803.5 ms | 543.6 ms | 232.9 ms | 189.6 ms | 7.5 ms | 7.9 ms | 34.4 ms | 31.8 ms | 23.0 ms | 60.9 ms | 61.1 ms |
| `read-text` | 1.2 ms | 2.0 ms | 761.3 ms | 503.6 ms | 204.9 ms | 145.6 ms | 1.4 ms | 1.4 ms | 1.2 ms | 1.1 ms | 1.0 ms | 1.8 ms | 1.1 ms |
| `snapshot` | 5.3 ms | 28.4 ms | 283.8 ms | 22.6 ms | 25.3 ms | 180.7 ms | 11.8 ms | 12.6 ms | 56.4 ms | 54.9 ms | not run: Puppeteer BiDi has no accessibility snapshot API | not run: WebdriverIO has no Firefox accessibility snapshot API | 11.0 ms |
| `screenshot` | 30.1 ms (1440x813, 57 KB, one frame 2/10) | 30.4 ms (1280x633, 30 KB, one frame 1/10) | 286.5 ms (1280x720, 32 KB, one frame 0/10) | 32.2 ms (1280x720, 32 KB, one frame 1/10) | 48.3 ms (1905x2053, 157 KB, one frame 0/10) | 179.6 ms (780x437/780x493, 21 KB, one frame 0/10) | 11.0 ms (1366x682, 47 KB, one frame 10/10) | 10.9 ms (1366x682, 47 KB, one frame 10/10) | 22.0 ms (1440x900, 62 KB, one frame 8/10) | 21.0 ms (1440x900, 62 KB, one frame 9/10) | 13.6 ms (1440x900, 63 KB, one frame 10/10) | 14.3 ms (1440x814, 56 KB, one frame 10/10) | 12.2 ms (1366x682, 47 KB, one frame 10/10) |
| `screenshot-720` | 20.2 ms, mean 21.5 (1280x720, 49 KB, one frame 7/10) | 26.5 ms, mean 27.6 (1280x720, 32 KB, one frame 3/10) | 289.3 ms, mean 288.1 (1280x720, 32 KB, one frame 0/10) | 32.9 ms, mean 32.0 (1280x720, 32 KB, one frame 0/10) | 17.9 ms, mean 19.3 (1280x720, 48 KB, one frame 8/10) | 171.9 ms, mean 171.2 (1280x720, 33 KB, one frame 0/10) | 12.3 ms, mean 13.0 (1280x720, 47 KB, one frame 10/10) | 12.5 ms, mean 12.7 (1280x720, 47 KB, one frame 10/10) | 20.6 ms, mean 23.0 (1280x720, 47 KB, one frame 7/10) | 19.9 ms, mean 22.8 (1280x720, 47 KB, one frame 6/10) | 12.4 ms, mean 12.4 (1280x720, 48 KB, one frame 10/10) | 13.4 ms, mean 14.1 (1280x720, 48 KB, one frame 10/10) | 13.9 ms, mean 14.2 (1280x720, 47 KB, one frame 10/10) |
| `form-batch` | 12.8 ms | 27.7 ms | 2102.0 ms (4 calls) | 1076.9 ms (4 calls) | 873.3 ms (4 calls) | 208.0 ms | 10.4 ms | 11.1 ms | 65.2 ms (4 calls) | 65.7 ms (4 calls) | 63.8 ms (4 calls) | 85.0 ms (4 calls) | 70.8 ms (4 calls) |
| `click-first` | 8.8 ms | 9.2 ms | 813.3 ms | 556.2 ms | 241.7 ms | 230.1 ms | 10.4 ms | 10.5 ms | 37.3 ms | 36.1 ms | 23.8 ms | 63.0 ms | 63.4 ms |
| `snapshot-first` | 13.8 ms | 51.0 ms | 299.3 ms | 37.5 ms | 51.3 ms | 229.8 ms | 18.3 ms | 18.8 ms | 107.4 ms | 105.1 ms | not run: Puppeteer BiDi has no accessibility snapshot API | not run: WebdriverIO has no Firefox accessibility snapshot API | 11.8 ms |
| `snapshot-again` | 5.3 ms | 49.9 ms | 292.9 ms | 31.1 ms | 52.6 ms | 234.5 ms | 12.8 ms | 12.5 ms | 95.9 ms | 93.2 ms | not run: Puppeteer BiDi has no accessibility snapshot API | not run: WebdriverIO has no Firefox accessibility snapshot API | 9.8 ms |
| `click-after-read` | 8.9 ms | 6.5 ms | 810.1 ms | 549.5 ms | 236.5 ms | 232.2 ms | 7.6 ms | 8.4 ms | 27.7 ms | 27.2 ms | not run: Puppeteer BiDi has no accessibility snapshot API, so no read before the click | not run: WebdriverIO has no Firefox accessibility snapshot API, so no read before the click | 61.6 ms |
| `click-large` | 47.1 ms | 84.8 ms | 2033.6 ms | 1739.5 ms | 315.4 ms | 14528.1 ms | 10.7 ms | 12.9 ms | 77.7 ms | 82.5 ms | 25.1 ms | 65.8 ms | 65.4 ms |
| `click-large-first` | 58.9 ms | 85.8 ms | 2216.4 ms | 1837.7 ms | 335.4 ms | 14345.4 ms | 12.3 ms | 14.3 ms | 124.3 ms | 123.6 ms | 35.6 ms | 71.5 ms | 66.9 ms |
| `goto-later` (later in the session) | 20.8 ms | 33.7 ms | 351.5 ms | 86.2 ms | 129.5 ms | 165.2 ms | 14.8 ms | 15.3 ms | 18.4 ms | 18.1 ms | 19.2 ms | 16.6 ms | 16.1 ms |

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
