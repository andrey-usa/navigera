# Matched operations (one call per op, warm session, median of 10)

Numbers: [bench run 46123280668](https://github.com/andrey-usa/navigera/actions/runs/46123280668).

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
(seed 46123280668, in publish.json): every tool meets the same moments. A
screenshot cell adds its one-frame share (reps under 24 ms), and `screenshot-720`
is ranked by its mean, the time expected over the frame grid; the other ops by
the median.

| op | `navigera` (this repo) | `agent-browser` 0.45.0 (Vercel Labs, Rust) | `playwright-cli` 0.1.25 (Microsoft) | Playwright MCP 0.0.86 (Microsoft) | Chrome DevTools MCP 1.14.0 (Google) | `browser-use` 1.0.9 (exec model) | navigera Firefox | Playwright Firefox Node API | Playwright Firefox Bun API | Puppeteer Firefox BiDi API | WebdriverIO Firefox BiDi API | Vibium Firefox API |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `goto` | 27.4 ms | 45.4 ms | 389.0 ms | 113.7 ms | 134.4 ms | 324.1 ms | 41.7 ms | 29.2 ms | 39.5 ms | 31.5 ms | 31.9 ms | 28.3 ms |
| `fill` | 5.0 ms | 6.2 ms | 287.3 ms | 10.2 ms | 226.3 ms | 165.7 ms | 4.5 ms | 8.4 ms | 8.8 ms | 31.1 ms | 12.5 ms | 6.5 ms |
| `click` | 7.0 ms | 6.4 ms | 828.5 ms | 554.3 ms | 238.9 ms | 243.9 ms | 9.1 ms | 39.1 ms | 38.7 ms | 33.7 ms | 61.2 ms | 61.0 ms |
| `click-submit` | 5.4 ms | 5.0 ms | 820.4 ms | 553.6 ms | 234.4 ms | 190.1 ms | 6.5 ms | 32.9 ms | 33.6 ms | 20.0 ms | 59.7 ms | 59.1 ms |
| `read-text` | 1.4 ms | 2.2 ms | 779.0 ms | 503.6 ms | 204.0 ms | 146.2 ms | 1.5 ms | 0.9 ms | 0.9 ms | 0.8 ms | 1.4 ms | 0.9 ms |
| `snapshot` | 6.7 ms | 31.2 ms | 301.8 ms | 26.1 ms | 26.0 ms | 189.8 ms | 11.9 ms | 69.7 ms | 68.7 ms | not run: Puppeteer BiDi has no accessibility snapshot API | not run: WebdriverIO has no Firefox accessibility snapshot API | 10.4 ms |
| `screenshot` | 32.9 ms (1440x813, 57 KB, one frame 0/10) | 33.3 ms (1280x633, 30 KB, one frame 0/10) | 313.4 ms (1280x720, 32 KB, one frame 0/10) | 35.7 ms (1280x720, 32 KB, one frame 0/10) | 58.7 ms (1905x2053, 157 KB, one frame 0/10) | 178.3 ms (780x437/780x493, 21 KB, one frame 0/10) | 12.8 ms (1366x682, 47 KB, one frame 10/10) | 25.5 ms (1440x900, 63 KB, one frame 0/10) | 27.3 ms (1440x900, 63 KB, one frame 0/10) | 16.8 ms (1440x900, 63 KB, one frame 10/10) | 16.3 ms (1440x814, 56 KB, one frame 10/10) | 13.8 ms (1366x682, 47 KB, one frame 10/10) |
| `screenshot-720` | 20.9 ms, mean 21.6 (1280x720, 49 KB, one frame 8/10) | 31.5 ms, mean 32.0 (1280x720, 32 KB, one frame 0/10) | 306.7 ms, mean 306.7 (1280x720, 32 KB, one frame 0/10) | 31.7 ms, mean 31.4 (1280x720, 32 KB, one frame 0/10) | 24.1 ms, mean 24.1 (1280x720, 49 KB, one frame 5/10) | 172.0 ms, mean 173.1 (1280x720, 33 KB, one frame 0/10) | 13.8 ms, mean 13.9 (1280x720, 48 KB, one frame 10/10) | 22.6 ms, mean 25.1 (1280x720, 48 KB, one frame 6/10) | 22.2 ms, mean 23.8 (1280x720, 48 KB, one frame 7/10) | 13.3 ms, mean 13.6 (1280x720, 48 KB, one frame 10/10) | 14.3 ms, mean 14.9 (1280x720, 48 KB, one frame 10/10) | 14.8 ms, mean 15.0 (1280x720, 48 KB, one frame 10/10) |
| `form-batch` | 23.0 ms | 22.9 ms | 2176.8 ms (4 calls) | 1083.8 ms (4 calls) | 884.7 ms (4 calls) | 209.7 ms | 10.3 ms | 71.3 ms (4 calls) | 64.8 ms (4 calls) | 62.1 ms (4 calls) | 80.5 ms (4 calls) | 68.5 ms (4 calls) |
| `click-large` | 59.2 ms | 88.5 ms | 2306.6 ms | 2047.6 ms | 325.6 ms | 18010.8 ms | 11.8 ms | 82.8 ms | 83.9 ms | 23.2 ms | 66.1 ms | 63.1 ms |
| `click-large-first` | 76.0 ms | 96.2 ms | 2632.0 ms | 2106.4 ms | 339.0 ms | 18523.4 ms | 14.3 ms | 141.6 ms | 140.8 ms | 41.5 ms | 67.8 ms | 65.9 ms |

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
