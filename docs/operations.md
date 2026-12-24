# Matched operations (one call per op, warm session, median of 10)

Numbers: [bench run 51485704073](https://github.com/andrey-usa/navigera/actions/runs/51485704073).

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
(seed 51485704073, in publish.json): every tool meets the same moments. A
screenshot cell adds its one-frame share (reps under 24 ms), and `screenshot-720`
is ranked by its mean, the time expected over the frame grid; the other ops by
the median.

On Chrome:

| op | `navigera` (this repo) | `agent-browser` 0.45.0 (Vercel Labs, Rust) | `playwright-cli` 0.1.27 (Microsoft) | Playwright MCP 0.0.88 (Microsoft) | Chrome DevTools MCP 1.17.0 (Google) | `browser-use` 1.0.12 (exec model) |
|---|---|---|---|---|---|---|
| `goto` (first after launch) | 32.0 ms | 58.4 ms | 523.0 ms | 141.1 ms | 144.3 ms | 493.3 ms |
| `fill` | 4.6 ms | 11.3 ms | 385.1 ms | 11.2 ms | 230.1 ms | 201.1 ms |
| `click` | 8.1 ms | 7.8 ms | 940.1 ms | 566.5 ms | 247.2 ms | 297.4 ms |
| `click-submit` | 6.2 ms | 6.4 ms | 941.3 ms | 554.8 ms | 241.3 ms | 223.9 ms |
| `read-text` | 1.9 ms | 3.3 ms | 880.0 ms | 502.9 ms | 205.0 ms | 167.3 ms |
| `snapshot` | 5.0 ms | 41.1 ms | 417.9 ms | 33.2 ms | 35.5 ms | 221.5 ms |
| `screenshot` | 29.8 ms (1440x813, 57 KB, one frame 0/10) | 32.8 ms (1280x633, 30 KB, one frame 0/10) | 420.9 ms (1280x720, 32 KB, one frame 0/10) | 43.7 ms (1280x720, 32 KB, one frame 0/10) | 72.7 ms (1905x2053, 157 KB, one frame 0/10) | 196.8 ms (780x493, 22 KB, one frame 0/10) |
| `screenshot-720` | 20.0 ms, mean 21.7 (1280x720, 49 KB, one frame 8/10) | 39.8 ms, mean 38.4 (1280x720, 32 KB, one frame 0/10) | 426.1 ms, mean 423.5 (1280x720, 32 KB, one frame 0/10) | 42.1 ms, mean 43.1 (1280x720, 32 KB, one frame 0/10) | 28.5 ms, mean 28.5 (1280x720, 48 KB, one frame 2/10) | 211.7 ms, mean 211.2 (1280x720, 33 KB, one frame 0/10) |
| `form-batch` | 13.7 ms | 26.0 ms | 2608.3 ms (4 calls) | 1094.3 ms (4 calls) | 880.6 ms (4 calls) | 259.8 ms |
| `click-first` | 11.0 ms | 11.5 ms | 953.5 ms | 573.8 ms | 237.6 ms | 302.9 ms |
| `snapshot-first` | 18.8 ms | 77.6 ms | 446.8 ms | 56.1 ms | 76.6 ms | 304.6 ms |
| `snapshot-again` | 5.1 ms | 76.2 ms | 435.2 ms | 46.6 ms | 71.0 ms | 302.8 ms |
| `click-after-read` | 9.9 ms | 7.2 ms | 950.6 ms | 571.5 ms | 235.1 ms | 291.3 ms |
| `click-other` | 9.5 ms | 7.4 ms | 957.2 ms | 566.4 ms | 238.2 ms | 293.3 ms |
| `click-large` | 69.5 ms | 102.4 ms | 2717.0 ms | 2321.3 ms | 340.3 ms | 22539.7 ms |
| `click-large-first` | 90.0 ms | 106.0 ms | 2982.8 ms | 2460.4 ms | 361.8 ms | 23104.2 ms |
| `goto-later` (later in the session) | 35.0 ms | 51.0 ms | 520.7 ms | 129.6 ms | 138.3 ms | 213.8 ms |

On Firefox:

| op | navigera Firefox | navigera Firefox (Vibium build) | Playwright Firefox Node API | Playwright Firefox Bun API | Puppeteer Firefox BiDi API | WebdriverIO Firefox BiDi API | Vibium Firefox API |
|---|---|---|---|---|---|---|---|
| `goto` (first after launch) | 81.8 ms | 54.3 ms | 45.6 ms | 52.9 ms | 40.0 ms | 48.9 ms | 37.0 ms |
| `fill` | 3.9 ms | 5.2 ms | 10.7 ms | 10.1 ms | 47.5 ms | 16.5 ms | 14.2 ms |
| `click` | 10.5 ms | 10.8 ms | 46.9 ms | 39.3 ms | 42.1 ms | 65.3 ms | 64.8 ms |
| `click-submit` | 8.4 ms | 8.1 ms | 34.9 ms | 36.6 ms | 22.6 ms | 60.8 ms | 61.3 ms |
| `read-text` | 2.4 ms | 2.2 ms | 1.3 ms | 1.2 ms | 1.4 ms | 2.4 ms | 1.7 ms |
| `snapshot` | 15.5 ms | 15.2 ms | 107.4 ms | 104.2 ms | not run: Puppeteer BiDi has no accessibility snapshot API | not run: WebdriverIO has no Firefox accessibility snapshot API | 15.3 ms |
| `screenshot` | 18.1 ms (1366x682, 47 KB, one frame 10/10) | 16.2 ms (1366x682, 47 KB, one frame 10/10) | 31.5 ms (1440x900, 62 KB, one frame 0/10) | 31.4 ms (1440x900, 62 KB, one frame 0/10) | 20.5 ms (1440x900, 63 KB, one frame 8/10) | 21.5 ms (1440x814, 56 KB, one frame 7/10) | 18.9 ms (1366x682, 47 KB, one frame 9/10) |
| `screenshot-720` | 16.9 ms, mean 16.9 (1280x720, 47 KB, one frame 10/10) | 16.4 ms, mean 16.8 (1280x720, 47 KB, one frame 10/10) | 28.9 ms, mean 30.1 (1280x720, 47 KB, one frame 0/10) | 27.8 ms, mean 29.6 (1280x720, 47 KB, one frame 0/10) | 15.8 ms, mean 16.1 (1280x720, 48 KB, one frame 10/10) | 17.0 ms, mean 17.9 (1280x720, 48 KB, one frame 9/10) | 19.3 ms, mean 20.3 (1280x720, 47 KB, one frame 9/10) |
| `form-batch` | 12.1 ms | 11.5 ms | 81.1 ms (4 calls) | 70.2 ms (4 calls) | 64.6 ms (4 calls) | 91.8 ms (4 calls) | 74.0 ms (4 calls) |
| `click-first` | 11.7 ms | 12.2 ms | 41.3 ms | 42.8 ms | 26.3 ms | 64.4 ms | 64.2 ms |
| `snapshot-first` | 24.9 ms | 23.6 ms | 202.4 ms | 197.9 ms | not run: Puppeteer BiDi has no accessibility snapshot API | not run: WebdriverIO has no Firefox accessibility snapshot API | 16.4 ms |
| `snapshot-again` | 16.8 ms | 17.8 ms | 181.7 ms | 182.0 ms | not run: Puppeteer BiDi has no accessibility snapshot API | not run: WebdriverIO has no Firefox accessibility snapshot API | 13.9 ms |
| `click-after-read` | 7.9 ms | 8.3 ms | 28.5 ms | 27.9 ms | not run: Puppeteer BiDi has no accessibility snapshot API, so no read before the click | not run: WebdriverIO has no Firefox accessibility snapshot API, so no read before the click | 61.4 ms |
| `click-other` | 8.0 ms | 8.7 ms | 30.0 ms | 28.9 ms | not run: Puppeteer BiDi has no accessibility snapshot API, so no read before the click | not run: WebdriverIO has no Firefox accessibility snapshot API, so no read before the click | 61.2 ms |
| `click-large` | 10.6 ms | 12.9 ms | 99.2 ms | 95.6 ms | 24.7 ms | 66.2 ms | 65.2 ms |
| `click-large-first` | 13.0 ms | 15.3 ms | 178.2 ms | 174.0 ms | 44.1 ms | 70.7 ms | 67.5 ms |
| `goto-later` (later in the session) | 28.7 ms | 33.9 ms | 32.0 ms | 30.1 ms | 30.9 ms | 24.5 ms | 23.6 ms |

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
