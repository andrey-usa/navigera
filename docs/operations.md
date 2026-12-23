# Matched operations (one call per op, warm session, median of 10)

Numbers: [bench run 51202741128](https://github.com/andrey-usa/navigera/actions/runs/51202741128).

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
(seed 51202741128, in publish.json): every tool meets the same moments. A
screenshot cell adds its one-frame share (reps under 24 ms), and `screenshot-720`
is ranked by its mean, the time expected over the frame grid; the other ops by
the median.

| op | `navigera` (this repo) | `agent-browser` 0.45.0 (Vercel Labs, Rust) | `playwright-cli` 0.1.27 (Microsoft) | Playwright MCP 0.0.88 (Microsoft) | Chrome DevTools MCP 1.17.0 (Google) | `browser-use` 1.0.12 (exec model) | navigera Firefox | navigera Firefox (Vibium build) | Playwright Firefox Node API | Playwright Firefox Bun API | Puppeteer Firefox BiDi API | WebdriverIO Firefox BiDi API | Vibium Firefox API |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `goto` (first after launch) | 29.8 ms | 53.2 ms | 509.8 ms | 135.2 ms | 144.4 ms | 500.4 ms | 67.3 ms | 64.4 ms | 49.2 ms | 44.6 ms | 41.2 ms | 71.2 ms | 45.2 ms |
| `fill` | 4.2 ms | 7.7 ms | 376.7 ms | 11.5 ms | 231.0 ms | 202.3 ms | 4.1 ms | 4.0 ms | 10.2 ms | 10.6 ms | 40.3 ms | 17.2 ms | 16.5 ms |
| `click` | 7.9 ms | 8.0 ms | 930.3 ms | 557.2 ms | 241.0 ms | 310.4 ms | 10.8 ms | 10.9 ms | 43.0 ms | 42.4 ms | 33.0 ms | 64.2 ms | 64.0 ms |
| `click-submit` | 6.2 ms | 6.0 ms | 925.2 ms | 555.5 ms | 238.2 ms | 227.4 ms | 8.0 ms | 7.8 ms | 41.2 ms | 40.4 ms | 26.0 ms | 61.6 ms | 61.8 ms |
| `read-text` | 1.6 ms | 2.9 ms | 869.3 ms | 503.6 ms | 204.6 ms | 167.8 ms | 2.5 ms | 2.2 ms | 1.5 ms | 1.4 ms | 1.3 ms | 2.0 ms | 1.7 ms |
| `snapshot` | 4.8 ms | 41.4 ms | 401.6 ms | 33.1 ms | 35.3 ms | 225.9 ms | 15.7 ms | 15.6 ms | 104.4 ms | 102.2 ms | not run: Puppeteer BiDi has no accessibility snapshot API | not run: WebdriverIO has no Firefox accessibility snapshot API | 15.8 ms |
| `screenshot` | 33.3 ms (1440x813, 57 KB, one frame 1/10) | 34.5 ms (1280x633, 30 KB, one frame 0/10) | 410.2 ms (1280x720, 32 KB, one frame 0/10) | 46.8 ms (1280x720, 32 KB, one frame 0/10) | 71.2 ms (1905x2053, 157 KB, one frame 0/10) | 195.9 ms (780x493, 22 KB, one frame 0/10) | 16.9 ms (1366x682, 47 KB, one frame 10/10) | 16.6 ms (1366x682, 47 KB, one frame 10/10) | 31.7 ms (1440x900, 62 KB, one frame 0/10) | 31.7 ms (1440x900, 62 KB, one frame 0/10) | 20.3 ms (1440x900, 63 KB, one frame 8/10) | 20.8 ms (1440x814, 56 KB, one frame 9/10) | 18.0 ms (1366x682, 47 KB, one frame 10/10) |
| `screenshot-720` | 22.9 ms, mean 24.7 (1280x720, 49 KB, one frame 6/10) | 35.1 ms, mean 37.3 (1280x720, 32 KB, one frame 0/10) | 406.0 ms, mean 409.7 (1280x720, 32 KB, one frame 0/10) | 40.5 ms, mean 41.3 (1280x720, 32 KB, one frame 0/10) | 29.4 ms, mean 28.6 (1280x720, 48 KB, one frame 1/10) | 212.0 ms, mean 209.5 (1280x720, 33 KB, one frame 0/10) | 16.8 ms, mean 17.0 (1280x720, 47 KB, one frame 10/10) | 16.6 ms, mean 16.6 (1280x720, 47 KB, one frame 10/10) | 27.9 ms, mean 29.9 (1280x720, 47 KB, one frame 0/10) | 28.2 ms, mean 29.9 (1280x720, 47 KB, one frame 0/10) | 16.6 ms, mean 17.2 (1280x720, 48 KB, one frame 10/10) | 17.5 ms, mean 18.2 (1280x720, 48 KB, one frame 9/10) | 18.4 ms, mean 19.0 (1280x720, 47 KB, one frame 10/10) |
| `form-batch` | 14.0 ms | 22.4 ms | 2543.4 ms (4 calls) | 1094.7 ms (4 calls) | 879.0 ms (4 calls) | 260.4 ms | 12.2 ms | 11.2 ms | 80.7 ms (4 calls) | 74.0 ms (4 calls) | 64.2 ms (4 calls) | 93.0 ms (4 calls) | 73.7 ms (4 calls) |
| `click-first` | 11.2 ms | 11.1 ms | 936.8 ms | 568.5 ms | 239.0 ms | 297.3 ms | 12.1 ms | 12.8 ms | 46.1 ms | 42.6 ms | 23.8 ms | 64.1 ms | 64.7 ms |
| `snapshot-first` | 17.2 ms | 74.2 ms | 424.7 ms | 54.4 ms | 75.8 ms | 309.1 ms | 27.2 ms | 25.6 ms | 194.5 ms | 199.5 ms | not run: Puppeteer BiDi has no accessibility snapshot API | not run: WebdriverIO has no Firefox accessibility snapshot API | 16.4 ms |
| `snapshot-again` | 5.1 ms | 76.6 ms | 409.7 ms | 46.0 ms | 71.2 ms | 298.6 ms | 17.8 ms | 16.7 ms | 170.8 ms | 174.8 ms | not run: Puppeteer BiDi has no accessibility snapshot API | not run: WebdriverIO has no Firefox accessibility snapshot API | 13.6 ms |
| `click-after-read` | 10.2 ms | 6.9 ms | 939.9 ms | 564.1 ms | 238.7 ms | 292.9 ms | 8.1 ms | 8.5 ms | 27.5 ms | 28.6 ms | not run: Puppeteer BiDi has no accessibility snapshot API, so no read before the click | not run: WebdriverIO has no Firefox accessibility snapshot API, so no read before the click | 61.3 ms |
| `click-other` | 9.9 ms | 7.5 ms | 935.5 ms | 567.0 ms | 238.7 ms | 295.7 ms | 8.3 ms | 8.6 ms | 29.4 ms | 29.0 ms | not run: Puppeteer BiDi has no accessibility snapshot API, so no read before the click | not run: WebdriverIO has no Firefox accessibility snapshot API, so no read before the click | 61.2 ms |
| `click-large` | 71.0 ms | 97.9 ms | 2570.5 ms | 2265.4 ms | 337.2 ms | 22183.1 ms | 11.2 ms | 12.7 ms | 96.6 ms | 94.1 ms | 27.7 ms | 66.5 ms | 65.3 ms |
| `click-large-first` | 87.2 ms | 97.3 ms | 2840.8 ms | 2410.0 ms | 355.2 ms | 22688.7 ms | 12.7 ms | 14.6 ms | 175.6 ms | 175.8 ms | 44.0 ms | 70.6 ms | 67.8 ms |
| `goto-later` (later in the session) | 30.8 ms | 49.0 ms | 489.0 ms | 126.8 ms | 138.0 ms | 203.6 ms | 23.8 ms | 23.1 ms | 31.1 ms | 29.6 ms | 32.2 ms | 30.7 ms | 22.8 ms |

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
