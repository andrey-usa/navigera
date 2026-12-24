# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Changed

- The docs are written anew: a short page for each task, and every example is a
  command that was run, with what it printed. New pages show how to sign in,
  run several agents, see a page as its users do, mock an API, and keep a
  session to some sites. The reference has a page for each kind of target,
  for the output, the options and
  [every error message](https://navigera.dev/reference/errors.html). They
  replace the one long manual, `docs/navigera.md`.
- The docs pages on [navigera.dev](https://navigera.dev/) look like its start
  page: the same header, footer, colours, type and terminal blocks, light or
  dark with the system. They load the start page's one font and no
  highlighting script.
- Comments in the docs' and the skill's command examples stand on their own
  line above the command when they are long. On the site a long one beside
  its command wrapped, and its end looked like a second command.
- The README and the start page say what Chrome, Lightpanda and Moli are each
  good for, and name the other browsers navigera drives. "Experimental" now
  says what it means: navigera's support for a browser, not the browser.
- The benchmark pages open with a summary, give medians throughout, and list
  [every measure another tool won](https://navigera.dev/benchmarks/losses.html),
  with the reasons. They compare tools on the same browser, and no longer set
  one browser's numbers beside another's.
- The npm, PyPI, Homebrew and Scoop packages name
  [navigera.dev](https://navigera.dev/) as their homepage.

### Fixed

- `a11y` right after `goto` could say "no violations" of a page that was
  still loading: it checked the placeholder. `a11y` and `pdf` now wait for the
  page's data first, as `ax` and `screenshot` do.
- `wait --gone` that gives up says what is "still there". It said "gone not
  seen".
- `url` and `get url` print the page's address every time. In the default
  output they said `ok` when the page had not moved since the last command.
- A read after a click gave up on the click's own request after 1 s: an
  answer that took 2 s was read as "Loading...", or, where the page leaves
  the old rows standing, the click said `ok` as if nothing had changed. And
  that URL then counted as a long poll's for the rest of the tab's life, so
  the next click's request there was not waited for at all, however quick. An
  action's own request now holds the read after it for up to 3 s, the wait's
  limit, and only a request open longer makes its URL a long poll's. The cost:
  a click that opens a real long poll holds one read for 3 s, not 1 s, once
  per URL (tests in [run 51518579984](https://github.com/andrey-usa/navigera/actions/runs/51518579984)).
  An A/B of the everyday operations showed no change in their speed
  ([run 51518601586](https://github.com/andrey-usa/navigera/actions/runs/51518601586)).
- Over chromedriver's WebDriver BiDi (`--webdriver <url> --bidi`) with Chrome
  159, `network` right after an `eval` or an action could leave out a request
  that had just been answered. This chromedriver reports a request only some
  milliseconds after the page has its answer. `network` now asks the page
  which requests it finished, waits up to 500 ms for one that is not in the
  list yet, and names any that still did not come.
- On Obscura 0.2.9, `ax` of a page with an iframe printed the page inside its
  own iframe, again and again, up to the output's limit. Asked for a frame's
  accessibility tree, Obscura answers with the whole page's. A tree that holds
  the very `<iframe>` it was asked for is no longer taken for the frame's: the
  frame's form is listed after the tree, as on Obscura 0.2.7.
- A page that loads its data for more than 1 s was read at its "Loading..."
  line, and at once on every later visit. While the page says it is loading,
  the read now waits on for the answer, 3 s in all. Any other page is still
  read after 1 s of a request that may be a long poll.
- A read that stops waiting for a request says which, once: ``still open after
  3.0 s: GET /api/orders; if something is missing, `ax` again``.
- The docs said the wait ignores requests open longer than 5 s. It was 1 s.
- `--engine lightpanda`, `moli` and `obscura` start sooner: navigera looked
  for the engine's server every 100 ms, and each one listens well before the
  first of those. It now looks after 1 ms and then at growing intervals. A
  cold start on Lightpanda 1.0.10 took 0.03 s
  ([run 51485704073](https://github.com/andrey-usa/navigera/actions/runs/51485704073)),
  before 0.11 s ([run 51202741128](https://github.com/andrey-usa/navigera/actions/runs/51202741128)),
  on the same machine type.
- The install page said navigera looks for a browser in Playwright's and
  Puppeteer's caches. It doesn't; the page now gives the order it does use.
- The docs page `navigera --help` had a dash for the two hyphens in its title.
- The docs said navigera never sends Chrome `Runtime.enable`. It does, to hear a
  page's console and its errors.

## [0.21.0] - 2026-12-23

### Security

- Lightpanda 1.0.9 and later: a page opened with `target=_blank` or
  `window.open` is a page of its own, whose first request Lightpanda
  sends before navigera can check it, so `--allow-domains` can't stop
  that one (Lightpanda issue
  [#5209](https://github.com/lightpanda-io/browser/issues/5209); CI run [50494098011](https://github.com/andrey-usa/navigera/actions/runs/50494098011):
  on 1.0.10 the refused host got the popup's request, on 1.0.8 it got
  none). On 1.0.10, which reports such a popup, navigera now closes it
  as soon as it starts to navigate where the allowlist refuses: in run
  [50495300424](https://github.com/andrey-usa/navigera/actions/runs/50495300424)
  the close came first for 40 of 40 popups (20 by a link, 20 by a
  script), but it is a race, so the response says the popup's first
  request may have gone out. Such a popup is never loaded in the tab.
  1.0.9 reports popups nowhere. The docs say to use Chrome or Lightpanda
  1.0.8 where popups must stay inside the allowlist.

### Changed

- The docs are at [navigera.dev](https://navigera.dev/), which opens on a
  start page; the docs' own front page is `docs.html`. Pages keep their
  paths, and the site also serves `install.sh` and `install.ps1`.
- A command typed without a session that needs an open page (`fill`,
  `click`, `ax`, `text`, `quit` and all but `goto`, `eval`, `http`, `cdp`,
  `status` and `batch`) is refused at once and told how to start one, with
  exit code 2. It ran in a blank browser of its own: `goto` and then
  `fill` waited 5 seconds to say "no element", and `text` printed an
  empty line. Commands with `--electron` run as before.
- Compact output (the CLI's default, for agents) says the same in fewer
  tokens. `ax` and `ax --grep` print a table row, a paragraph with links
  or code in it, and a container of one line on one line, and leave out a
  picture named as its link is; `start` prints the session's name alone
  (`status` has its log, pid and socket), and `goto` leaves out the
  address when the page opened where it was sent. A select whose choice
  changed is told without its list of options, lines that are gone are
  counted past ten, and "waited N ms for network quiet" is printed only
  when the wait ran out. `--output raw` and `json`, `expect ax` and MCP
  print what they did. With the shorter skill below, the agent eval's
  seven tasks, 8 runs each on DeepSeek-V4.1-Flash-1214, took 18% fewer
  input tokens [11, 29] and 12% fewer turns [6, 18] than the build
  before, 56 of 56 passed on both (runs
  [51185324678](https://github.com/andrey-usa/navigera/actions/runs/51185324678)
  and [51185328941](https://github.com/andrey-usa/navigera/actions/runs/51185328941)).
- The skill, and the plugin's, says everything once and is shorter, with an
  example of the tree, one first call, and no turn spent on a version
  check. A test holds both files, and what one session on the test shop
  prints, to a size.
- The skill no longer asks for `quit`: an idle session ends by itself
  after 10 minutes, and agents spent a whole turn on it however it was
  worded. It also says to close a consent banner first. Same seven
  tasks and model: 6% fewer turns [1, 13] and 4.5% fewer new input
  tokens [0.3, 8.7], 56 of 56 passed on both (runs
  [51194778704](https://github.com/andrey-usa/navigera/actions/runs/51194778704)
  and [51194839601](https://github.com/andrey-usa/navigera/actions/runs/51194839601)).
- What an action changed in a table is told by row: a row that came or
  went is one line with all its cells. Lines were matched by their text
  alone, so the next page of a table said only the cells that no row of
  the last page had (`+ cell "A-14"`, without its amount or status).
- A read of the page patched from the last one asks for what changed in
  the same round trip as the listener and node counts it checks first:
  one round trip fewer per read again, and per click, fill or press
  after a read. The answer is the same. The benchmark's ops A/B on CI
  (run [50737971171](https://github.com/andrey-usa/navigera/actions/runs/50737971171), Chrome 158, 6 rounds, against the build
  before): snapshot 5.25 -> 5.06 ms (-0.31 [-0.46, -0.12], its A/A
  -0.02) and snapshot-again 5.36 -> 5.00 ms (-0.37 [-0.72, -0.06], A/A
  -0.05); click-after-read 9.87 -> 9.19 ms is not resolved (-0.83
  [-1.73, +0.82]); no other op resolved a change (form-batch not judged:
  its A/A differed from itself).
- A read finds what a user could click, and the `#id` / `.class` / icon
  hint of each element, with less work: children kept in flat lists,
  each element's attributes read once, each hint written once. The
  answer is the same: on 90 saved pages (the benchmark's three and 87
  of the test sites') the marks match the build before's exactly.
  Measured with callgrind (the static release build, Chrome 158, the
  benchmark's page_a, 20 reps): the marks 2.29M -> 1.30M instructions a
  read. They are made beside the tree's index (1.21M), which now waits
  about 0.1M on them instead of 1.1M. An `ax` made after a script
  cleared two fields 7.80M -> 6.81M; that `ax` and the click's change
  report after it 17.78M -> 15.81M. Too little to resolve in time on CI:
  the ops A/B (run [50741920600](https://github.com/andrey-usa/navigera/actions/runs/50741920600), Chrome 158, 12 rounds) has snapshot
  -0.10 ms [-0.13, -0.06], within what its A/A moved (-0.16 [-0.51,
  +0.02]), and snapshot-again -0.09 [-0.23, +0.00]; no op resolved a
  change.
- A read patched from the last one, and the change report of a click,
  fill or press after a read, do less work around the reading: the
  elements with a listener are looked up with the same fast hash the
  snapshot's node ids use (one lookup per element each such read), and
  the timing and diagnostic switches are read from the environment once
  instead of on every call (several thousand instructions a call with
  the static build). The answer is the same. Measured with callgrind
  (the static release build, Chrome 158, the benchmark's page_a, 20
  reps): an `ax` made after a script cleared two fields 6.81M -> 6.51M
  instructions; a click on the order button after a read, with its
  change report, 7.81M -> 7.48M. No time is claimed: that is below what
  the ops A/B resolves on CI (its A/A moved snapshot by 0.16 ms in run
  [50741920600](https://github.com/andrey-usa/navigera/actions/runs/50741920600)).
- A read of the page patched from the last one brings the ids of what
  changed in its own round trip, where it asked for each in another; and
  the record of changes it leaves for the next read takes what this one
  just checked (the style sheets, the form controls' state, what the
  state-dependent style rules match) instead of looking again. The
  answer is the same. The benchmark's ops A/B on CI (run
  [51075354828](https://github.com/andrey-usa/navigera/actions/runs/51075354828), Chrome 158, Xeon 6973P-C, 24 rounds of 20
  reps on five ops, against the build before): click-after-read
  9.37 -> 8.81 ms (-0.54 [-0.60, -0.41], its A/A -0.03 [-0.19, +0.17]),
  click-other 9.64 -> 9.09 (-0.59 [-0.79, -0.45], A/A +0.04 [-0.16,
  +0.22]), snapshot 5.25 -> 4.66 (-0.58 [-0.64, -0.54], A/A +0.01
  [-0.01, +0.06]); click-submit and read-text, which it does not touch,
  did not move. Two shorter runs of this change, 12 rounds of 5 reps
  (runs [50950710689](https://github.com/andrey-usa/navigera/actions/runs/50950710689) and [50980003665](https://github.com/andrey-usa/navigera/actions/runs/50980003665)), were too noisy to
  resolve the clicks; a run of an earlier version of it, which had a
  defect, did ([50920823315](https://github.com/andrey-usa/navigera/actions/runs/50920823315)). agent-browser 0.45.0 is still ahead on
  both clicks: 6.2 against 8.7 ms and 6.7 against 8.5 in the full run
  before this change ([50994580658](https://github.com/andrey-usa/navigera/actions/runs/50994580658)).

### Fixed

- In the default output, an error the page threw once a click's request was
  answered (a sign-up form whose server answers 400) was mostly never said:
  not by the click, not by the next command, only by `errors`. The click
  says it now, and a dialog or a new tab opened that late too. A command
  that fails says what the page threw, and which dialogs it opened, while
  it ran.
- `wait --text` also takes the name of a visible control (`aria-label`,
  `placeholder`, `alt`, `title`), as `click --text` does: a wait for
  "Add Gear to cart", read off the tree, ran out beside the button of that
  name because the button itself reads "Add to cart".
- Compact output: a click that did nothing itself, on a menu the mouse
  opens, no longer says that nothing on the page changed above the lines
  that did.
- Chrome: a click no longer makes its element `clickable`. The listener
  navigera puts on the element to tell where the click went stayed there
  until the next click, or for 10 s, and was read as the page's: a plain
  `<div>` whose parent handles the click was reported as newly
  `clickable` by its own click, and by each `ax` after it. A click on
  another element then took the listener off, which had the page
  captured whole again instead of patched from the last read. The
  window's listener tells the same; the element has one only inside a
  closed shadow root, and only until its click. The benchmark's ops A/B
  on CI (run [50920818904](https://github.com/andrey-usa/navigera/actions/runs/50920818904), Chrome 158, 12 rounds, against the build
  before the fix) has a cell for it, `click-other`, a click after a read
  whose last click was on another button: 19.8 -> 8.5 ms (-10.98
  [-11.93, -10.61], its A/A -0.10 [-0.49, +0.32]); no other op resolved
  a change. agent-browser 0.45.0 takes 6.8 ms there.
- Lightpanda 1.0.10: a page opened with `target=_blank` or `window.open`
  is followed into the one tab again, and closed once followed (1.0.10
  reports it only to a connection that attaches new pages as they open,
  which navigera's Lightpanda session now does; its Lightpanda tests
  pass on 1.0.8 and 1.0.10 in run
  [50495300424](https://github.com/andrey-usa/navigera/actions/runs/50495300424)).
  CI tests 1.0.10 again; 1.0.9, which reports such a page nowhere, stays
  skipped.

## [0.20.0] - 2026-12-19

### Changed

- Firefox, Safari and the WebDriver servers: a read of a page whose
  content is the same, byte for byte, as the last whole-page read's (a
  second read, or a reload of the same page) prints the last read again
  instead of parsing and printing it anew. The benchmark's ops A/B on CI
  (run [50198674494](https://github.com/andrey-usa/navigera/actions/runs/50198674494), Firefox 162.0, 12 rounds, against the build before):
  snapshot-again 3.18 ms faster [-3.96, -1.50] (its A/A -0.36). The
  same run's snapshot (a read of the same unchanged page again) and
  snapshot-first (a reload of the same page) gained too, -2.43 and -3.62
  ms, but a read of a page that differs from the last one is not faster:
  with a page of its own for each read, both are no change resolved (run
  [50424852693](https://github.com/andrey-usa/navigera/actions/runs/50424852693):
  snapshot-first -0.52 ms [-1.44, +0.21], snapshot -0.26 [-2.31, +0.31]).
  The page's own read is most of such a read: 12.5 of 17.8 ms on page_a
  (run [50195150150](https://github.com/andrey-usa/navigera/actions/runs/50195150150)).
- Firefox, Safari and the WebDriver servers: the page's read asks each
  node for its type and value once, and tells a clickable element from
  the attribute names it reads anyway. The answer is the same: a test
  reads a page of the cases it reads apart with it and with a plain
  reference. At most about a millisecond: the ops A/B (run [50195818976](https://github.com/andrey-usa/navigera/actions/runs/50195818976),
  Firefox 162.0, 12 rounds) has snapshot -0.72 ms [-0.87, -0.39] and
  snapshot-first -1.05 [-1.62, -0.01], snapshot-again no change resolved,
  and a 60-round paired probe of the same reads resolved no change.

- A read of the page after a change prints again only what the change
  reached: the lines of every other element are copied from the last
  print. "Reached" counts what reads the change from outside the changed
  element: a label names its control, an element is named or described by
  another, a table's rows make it a data table, a row's cells make a
  header cell a row header, a fieldset's first legend keeps its controls
  enabled, a radio group's checked one clears its required radios, a
  shadow host's light nodes fill its slots, and the page's click handlers
  make an element clickable. A print the line limit cut keeps what it
  printed too. The print is the same: a debug build checks every print
  made this way against one made from scratch, and a test does in every
  build, on 4,901 prints of random pages changed at random and on the
  rows, fieldsets, moves and slots they rarely reach. Another document, a
  scoped read or other read options print
  from scratch, as before. Measured with callgrind (the static release
  build, Chrome 158, the benchmark's page_a, 20 reps): the click's change
  report 22.56M -> 12.27M instructions (its print of the page 12.30M ->
  1.62M), and the `ax` before it, made after a script cleared two fields,
  18.18M -> 7.80M. A first read, with nothing to reuse, pays for keeping
  what it printed: 21.36M -> 21.69M (+1.5%) on page_a, +1.1% on the
  1.1 MB page_c. The benchmark's ops A/B on CI (run [49700606643](https://github.com/andrey-usa/navigera/actions/runs/49700606643), Chrome
  158, 12 rounds, against the build before this and the change below):
  snapshot-again 7.1 -> 5.2 ms (-1.88 [-2.06, -1.64], its A/A -0.09),
  click-after-read 10.9 -> 9.5 ms (-1.47 [-1.78, -1.04]), form-batch
  13.9 -> 12.7 ms (-1.39 [-1.79, -0.71]), snapshot 4.3 -> 3.4 ms (-0.93
  [-1.06, -0.81]) and snapshot-first -0.31 ms [-0.77, -0.15]; every
  other op no change resolved.
- What an action reports it changed is worked out with less work: each line
  of the two trees is read once (its element's ref, and the line without
  it, hashed once with the standard keyed hasher, as page text needs),
  where every step of the comparison made the line's key again with three
  formatted searches. The report is the same: a test checks it against the
  first way on 3,000 generated pairs of trees. One difference, a fix: the
  ref comes out of the element's own tag, never out of page text that
  reads like one, so a name holding its own ref's text no longer makes a
  re-rendered element look changed. Measured with callgrind (the static
  release build, Chrome 158, the benchmark's page_a, ax then a batch of
  fill, fill, click, 20 reps): the comparison 5.86M -> 3.84M instructions,
  the click's change report 24.56M -> 22.56M.
  Scripts and commits: [bench/profile](bench/profile/README.md#the-change-report-after-a-click).
- A click after a read no longer waits for one more turn of the page's
  event loop when its look at the page, made after the click's handlers
  and their microtasks had run, finds nothing they queued still to run:
  no short timer (theirs or the last action's), no frame or idle callback,
  posted message or scheduler task. A request they started was sent before
  that look's answer. The turn stays whenever anything is queued, and on
  engines that are their own CDP server. It was not free: after typing
  into a form's fields, Chrome holds the turn's zero-delay timer until its
  next frame, so a click right after fills paid up to a frame (6-8 ms here)
  for a turn that found nothing. The benchmark's ops A/B on CI (run
  [49573905588](https://github.com/andrey-usa/navigera/actions/runs/49573905588), Chrome 158, 12 rounds, against the build before): form-batch
  24.8 -> 17.5 ms (-8.13 [-8.80, -6.97], its A/A -0.02) and click-after-read
  23.4 -> 14.2 ms (-9.68 [-10.13, -6.77]); every other op no change
  resolved but read-text (-0.18 ms) and screenshot (not judged: its A/A
  moved). A test clicks buttons that start
  a request at once, in a microtask, a zero-delay timer, a posted message
  and a scheduler task, alone and right after typing, and checks the
  report shows each answer.
- Chrome's page snapshot is read with less work: its columns of numbers
  are read without the general item path for the common one-byte integer
  and the plain double, and each list is made at the length the message
  gives (never more than the bytes left) instead of growing. The same
  values are read (a test checks every number form against the general
  read), and `ax` prints the same tree. Measured with callgrind (the
  static release build, Chrome 153, the benchmark's page_a, 20 `ax`
  calls): the read 9.85M -> 7.72M instructions a call, the whole `ax`
  34.45M -> 32.41M.
  Scripts and commits: [bench/profile](bench/profile/README.md#ax-on-a-chrome-page).
- `ax` looks up the elements it marks clickable, and their hints and
  texts, with the fast hasher the tree's other node-id maps use, not
  SipHash: 32.41M -> 31.22M instructions a call (same measurement), the
  same tree printed.
  Scripts and commits: [bench/profile](bench/profile/README.md#ax-on-a-chrome-page).
- `ax` on a page read from Chrome's snapshot (and the WebDriver engines'
  print) makes each tree node by its index in the snapshot, not by a
  string id: no id, parent id or child list written for each node, roles
  and property names borrowed, not copied; a text with no whitespace to
  collapse is read in place, not copied. The same tree printed (page_a,
  page_b, page_c: whole, cut, in full, scoped, as JSON). Same measurement:
  the tree's printing 17.4M -> 12.7M instructions a call, the whole `ax`
  31.22M -> 26.11M.
  Scripts and commits: [bench/profile](bench/profile/README.md#ax-on-a-chrome-page).
- Chrome's page snapshot: each column of numbers (and each row of a
  layout's styles and boxes) is read in one loop over its bytes, not
  number by number through the general reader; anything the loop is not
  sure of (a form Chrome does not write, a broken length) is read the old
  way from the same bytes. A test checks the loop against the old read on
  20,000 made-up columns. `ax` prints the same tree (page_a, page_b,
  page_c, eight ways). Same measurement: the snapshot's read 7.72M ->
  4.29M instructions a call, the whole `ax` 26.10M -> 22.67M.
  Scripts and commits: [bench/profile](bench/profile/README.md#ax-on-a-chrome-page).
- `ax` on a page of 800 DOM nodes or fewer is read from Chrome's page
  snapshot too, as a larger page already was, not from Chrome's own
  accessibility tree: the same text, refs aside, in 3.6 times less time (local
  timing) on a 400-node article (23.7 -> 6.6 ms a call, 45.4M -> 13.2M
  instructions; most of the old cost was Chrome's answer turned into JSON
  values) and a third less on a six-element page (3.3 -> 2.2 ms). A page
  whose snapshot would print otherwise is read from Chrome's tree as
  before: a canvas with fallback content (Chrome shows it; it has no box)
  and Chrome's JSON viewer (its controls are not in the snapshot). A test
  checks both trees print the same on such pages.
  Scripts and commits: [bench/profile](bench/profile/README.md#small-pages-read-from-the-snapshot).
- `ax` again on a large page (past 2,500 nodes), as an agent reads it,
  reads only what changed again when the page has a form's submit or
  reset button: Chrome marks those clickable by their kind, not by a
  listener, and the read took that mark with no listener behind it for a
  listener taken off, and captured the page whole every time. The
  benchmark's page_a (one such button): `ax` again 12.1-12.8 -> 5.7 ms
  (local, the same build otherwise); on CI, the ops benchmark's
  `snapshot-again` (a freshly loaded page_a read a second time, before
  any action; run [49202099061](https://github.com/andrey-usa/navigera/actions/runs/49202099061), n=30 each) 15.2 -> 6.5 ms median, 8.40 ms
  faster [7.99, 8.80]. A test reads a page with such
  buttons five times: no capture after the second read.
- `fill` sends the arm of its settle proof without waiting for its
  answer, as `eval` does: the page runs it before the fill, which comes
  right behind it on the same connection, so the proof is the same and
  the fill is one round trip shorter. `fill --keys`, which types with
  key events the browser may deliver first, still waits. Measured
  locally (Chrome 153, 40 paired reps against the build before, the
  benchmark's order form through a session): one fill 8.29 -> 7.67 ms by
  median, faster in 33 of 40 pairs; the benchmark's four-step form batch
  18.84 -> 17.13 ms, faster in 27 of 40. On CI it is not resolvable: the
  ops benchmark's A/B (30 reps in 6 sessions a build) gave one fill
  -0.4 ms (run [48216188975](https://github.com/andrey-usa/navigera/actions/runs/48216188975)), and the same build against itself differed
  by more, -0.8 ms in all 6 sessions (run [48348193534](https://github.com/andrey-usa/navigera/actions/runs/48348193534)).
- In a compact `batch`, a step whose change report a later action gives
  (a `fill` before a `click`) no longer waits for its own read of the URL,
  the title and what the page says: the later step's read supersedes it.
  The read is still written at once, so the step's `history` entry says
  what the page said after that step, and its answer is taken once a later
  command's is in. Measured locally (Chrome 153, 40 paired reps against
  the build before, the benchmark's four-step form batch through a
  session): 12.06 -> 11.00 ms by median, paired -1.44 ms, faster in 29 of
  40. On CI it is not resolvable: against the build before, the form batch
  was faster in 4 and 3 of 6 sessions (runs [48218400185](https://github.com/andrey-usa/navigera/actions/runs/48218400185), [48348210492](https://github.com/andrey-usa/navigera/actions/runs/48348210492)), and
  the same build against itself differed by about 2 ms (run [48348193534](https://github.com/andrey-usa/navigera/actions/runs/48348193534)).

### Fixed

- A session on the shared browser keeps the localStorage of an origin its
  storage snapshot could not read: a tab busy past the snapshot's 300 ms
  wait on it was skipped, and the snapshot, taken without that origin,
  replaced the last one, so a crash then restored nothing of it (a macOS
  run restored 0 origins). Now a snapshot that misses a tab keeps, for each
  origin it did not read, what the snapshot before held (up to 64 origins),
  and is tried again while the session is idle; a snapshot that reads every
  tab holds only what those tabs hold, so a page that cleared its storage
  and left for another site (a log-out) stays cleared. `status` says how many tabs the last snapshot missed
  (`storage_snapshot_missed_tabs`), and the session log which and why.
- What an action reports it changed names the right element when several
  lines read the same (two "Delete" buttons). Removing one reported the
  ref of one still there, and a new one above them reported the ref of an
  old one, so an agent could act on a ref it had been told was gone. Now
  a line matches the line that reads the same with the same ref first
  (the same element); one re-rendered as it was (same text, another ref)
  only in its own place, under the same unchanged element; and text, or
  an element that lost or got its ref, wherever it moved. Lines that are
  the same at the same place from either end of the two trees are not
  read at all. A test checks it against a simple reference on 3,000
  random pairs of trees, half of them with many lines that read the
  same. Where the old and the new report differ on those pairs, with one
  ref per element as a read prints them (386 pairs), the old report made
  352 false claims (a ref gone that is still there, or new that was
  there) and the new one none. It costs less, in instructions (callgrind;
  not timed on CI): with the static release build, Chrome 158 and the
  benchmark's page_a (20 reps), the click's tree comparison 3.82M ->
  0.59M and its whole change report 12.27M -> 9.03M; in the release
  library on glibc, two trees of different pages 5.45M -> 4.66M, and the
  36,083-line tree of page_c changed at both ends 67.1M -> 52.9M.

- CI tests Lightpanda's newest stable release other than 1.0.9, which
  reports a page's popups (`target=_blank`, `window.open`) nowhere over
  CDP, and 1.0.10, which reports one as a target of its own that
  navigera's one tab on Lightpanda does not adopt yet (CI run
  [50423810315](https://github.com/andrey-usa/navigera/actions/runs/50423810315): a click on a `target=_blank` link answered with the page
  it was on). On either navigera can't follow a popup, and the docs say
  so.
- serde 1.0.230: 1.0.229, which the lockfile had, was yanked upstream.
- On Linux and macOS, `start` no longer leaves its caller waiting for up
  to the session's idle timeout (600 s): the session server, the shared
  browser's host and a `--profile` browser kept every descriptor the
  caller had handed `start` open across exec, so a caller reading a pipe
  to its end hung until the session ended. `navigera start 9>&1 | cat`
  hung (40 s timeout here); it now ends in 0.13 s. On macOS a program
  that starts several sessions at once from threads (Rust sets
  close-on-exec on a new pipe there only after making it) could hand one
  `start` another's output pipe without meaning to. A detached process now
  gets none of them; `start`'s own descriptors are left as they are.
- `fcntl`, used to hand a Chrome launched on a pipe its two descriptors,
  is declared variadic, as in C. Declared with a fixed third argument, on
  Apple silicon that argument went into a register while `fcntl` reads it
  from the stack (Apple's arm64 convention for variadic arguments). No
  failure was seen from it.

## [0.19.1] - 2026-12-07

### Security

- serde_json 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650). A page could
  end a session: an `eval` that returns a crafted 1.7 MB object (nested
  `$serde_json::private::RawValue` keys) overflowed the stack of the
  session's CDP thread and aborted it. Now the `eval` fails with an error
  that names the cause, and the session goes on.

## [0.19.0] - 2026-12-05

### Added

- An answer that shows a document which is not the page asked for says so:
  the server's error page carries `status` (404, 500, ...) and a bot
  challenge carries `challenge` (`cloudflare`, `vercel`, `aws-waf`), each
  with a note saying what to do. `goto` answered "ok" with the title for a
  404, a 500 and Cloudflare's "Just a moment..." page before; only `errors`
  showed the failed load. Said once per document, on the answer that first
  shows it (a `goto`, a click that navigates, `back`, `reload`), and never
  for a page that is fine. The status comes from the page's own navigation
  entry, read with the URL and the title, so it costs no round trip; a
  challenge is recognized by the script of Cloudflare's challenge page or
  by the headers each service marks its challenge with, from the request
  log. Lightpanda asks `LP.getPageStatus` when neither tells. Safari gives
  a page no status: there the challenge page is still said, and a
  status once a `network` log is on. No cost measured: in
  [bench 46043211348](https://github.com/andrey-usa/navigera/actions/runs/46043211348)
  (10 reps, against the build before it on the same runner) goto took
  26.5 vs 25.4 ms by median and 26.2 vs 26.7 by mean, and every other
  action's fastest rep is within 0.4 ms of the build before, except the
  two screenshots, which take one or two 60 Hz frames either way.

- A `plugin/` bundle for the Claude plugin directory: a text-only skill
  that teaches navigera's own launched browser only (no attaching to the
  user's browser, no sign-in copying), whose setup points at the install
  instructions instead of downloading anything. The full skill under
  `skills/` is unchanged and stays the one the project's own marketplace
  serves.

### Changed

- A document's first click by selector, text or locator that comes after
  another action there by selector, text or locator (a `fill`, say) takes
  one round trip less. A click on a page that loaded under 10 s ago
  counts what listens as its press comes, with DevTools'
  `getEventListeners`, and asked for it in a round trip of its own when
  an earlier action had already set the document up. That action now
  asks for it in the evaluation it makes anyway. Locally (Chrome 153,
  raw CDP, 100 fresh documents each) that evaluation takes 1.78 ms
  instead of 1.43, and the click's own 1.60 ms round trip is gone. In
  [bench 46640250314](https://github.com/andrey-usa/navigera/actions/runs/46640250314)
  (Chrome 158, 40 freshly loaded listings each, a fill and then the timed
  click, against the build before it on the same runner) a document's
  first click took 7.36 ms instead of 8.86 by median, 1.05 ms less by mean
  (95% interval 0.37-1.72); the fill before it is not timed there. Reads,
  actions by ref and older documents don't ask for it, since a click by
  ref counts none. The read after each click and the state read at the
  end of each action also leave out comment lines and indentation now,
  like navigera's other page scripts: 6,048 -> 4,244 bytes and 5,477 ->
  3,777.
- The first `ax` on a new document no longer tries to patch the last
  document's tree. A read keeps its snapshot, so the read after an action
  captures only what changed; on a new document that snapshot's change
  journal went with the old page, yet the read still asked for the
  document's listeners and sent the 27 KB patch function before it
  captured the page whole. It now captures straight away, arming a
  journal with the 11 KB function alone, and fetches the document's
  handle in the same round trip, so the patched read after it asks for
  the listeners with its first command. On a page large enough for a
  journal (the bench's page_a, Chrome 153, CDP trace) a document's first
  read makes 4 round trips before its capture instead of 6, and the
  second read 3 as before. The patch function now goes with the first
  read that patches, once per document, so that read's call carries
  27 KB instead of 0.2 KB: locally the first read's call took 0.5 ms less
  and the second's 0.56 ms more. In
  [bench 46481746483](https://github.com/andrey-usa/navigera/actions/runs/46481746483)
  (Chrome 158, 20 freshly loaded listings each, against the build before
  it on the same runner) a document's first `ax` took 20.70 ms instead of
  22.20 by median, 1.50 ms less by mean (95% interval 1.14-1.86), and an
  `ax` repeated on one document 5.90 vs 5.97 by median.
- `ax` on Firefox, Safari and WebDriver servers reads the page with less
  work in the page's own script: children by sibling instead of each
  node's `childNodes` list, attributes by index, and its stack in four
  columns instead of an array per node. The snapshot is the same, byte
  for byte (the bench's three pages, Chrome; its listing, Firefox). On
  Firefox 161 (raw WebDriver BiDi, 30 freshly loaded listings in each of
  four browsers,
  [run 46641870036](https://github.com/andrey-usa/navigera/actions/runs/46641870036)
  and [run 46644432671](https://github.com/andrey-usa/navigera/actions/runs/46644432671))
  a document's first read took 14.2-15.0 ms by median instead of
  15.2-17.5, and its second 9.6-11.0 instead of 12.5-16.0.
- `ax` on Firefox, Safari and WebDriver servers makes no map from ids to
  nodes as it reads: an action by ref finds its element by walking the
  page, as the read does, until it meets the node with that id, and keeps
  up to 64 it found for later actions. The read's answer is smaller
  too: a layout row's computed styles as one index into a table of the
  page's few distinct sets, and boxes only for elements, four numbers each
  in one list (the bench's listing on Firefox 161: 205,876 -> 165,721
  bytes). The tree printed is the same, byte for byte (the bench's three
  pages, Chrome and Firefox). In
  [run 46711016503](https://github.com/andrey-usa/navigera/actions/runs/46711016503)
  (Firefox 161, 60 freshly loaded listings per build, against the build
  before it on the same runner) a document's first `ax` took 26.13 ms
  instead of 28.66 by median (the difference's 95% interval 1.07-3.97 ms,
  p 0.0001), reading the answer 0.91 ms instead of 1.27, and a third `ax`
  on one document 19.03 instead of 20.50. Finding an element by ref costs
  the page 0.40 ms for the listing's last node, 0.20 for one halfway, and
  0.01 for the same ref again.
- `ax` on Firefox, Safari and WebDriver servers prints the page as Chrome's
  read does: the printer makes only the tree nodes it reaches, the
  clickable elements are read on a second thread beside it, and the tree
  and the snapshot are freed after the answer, not before it. On every
  engine the printer makes fewer strings: a name compared with the text
  below it word by word instead of joined into a new one, a test for
  "any text below" that copies none, whitespace squashed in one pass. The
  tree printed is the same, byte for byte (the bench's three pages, both
  snapshot kinds, at the default limit, in full text and with every ref).
  Locally (glibc build, medians of 20) the printer runs 12.6% fewer
  instructions on a whole tree of the bench's listing (3,040 nodes) and
  7.7% fewer on Chrome's lazy one, and a WebDriver read of the listing
  spends 3.18 ms between the page's answer and the text instead of 3.89;
  of the 117,308-node page, 72 ms instead of 146. On CI the gain on the
  listing is smaller: in
  [run 46812745406](https://github.com/andrey-usa/navigera/actions/runs/46812745406)
  (Firefox 161, static musl builds, 60 freshly loaded listings per build,
  against the build before it on the same runner) printing took 3.92 ms
  instead of 4.10 by median (mean 0.24 ms less, 95% interval 0.50 less to
  0.04 more), reading the page's answer 0.06 ms longer (that code is
  unchanged; the cause is not found), and a document's first `ax` as a
  whole is within the run's noise (26.45 ms against 26.90 by median, the
  shift's 95% interval -2.14 to +1.03).
- `ax` stops reading a page at its line limit when the page flattens into
  its rows (rows of plain wrappers under the body): to drop label text
  that repeats a control's name, the printer read every row before its
  first line, because the control could be anywhere among them. Such text
  is now dropped only within 64 siblings of its control (on 18 public
  pages the farthest was 5), and a node's children are made as the
  printer reaches them. The tree printed is the same, byte for byte, on
  the bench's three pages (both snapshot kinds, at the default limit, in
  full text and with every ref) and on those 18 pages. Locally (static
  musl build with its mimalloc allocator, medians of 20, against the
  build before it) the default `ax` of the bench's 117,308-node page
  spends 9-12 ms in the printer instead of 60-85; the listing (3,040
  nodes) and the 8,018-node page are within noise of the build before.
  In [run 47026860922](https://github.com/andrey-usa/navigera/actions/runs/47026860922)
  (Chrome 158 and Firefox 161, static musl builds, 30 freshly loaded
  documents of the large page and 60 of the listing per build, against
  the build before it on the same runner) the large page's first `ax`
  took 709 ms instead of 757 on Chrome by median (the shift's 95%
  interval 35-59 ms less) and a repeated one 49 instead of 87; on
  Firefox printing took 25 ms instead of 65 and the first `ax` 457
  instead of 485 (22-39 ms less). On the listing the first `ax` is within
  the run's noise on both (Chrome 20.33 against 20.21 ms, the shift's
  95% interval -0.10 to +0.31) and Firefox's printing is the same (4.04
  against 4.00); a third `ax` there took 0.50 ms longer on Firefox
  (+0.11 to +0.92), all of it in Firefox's own answer to the page call,
  whose code is unchanged.
- The search for a page's open shadow roots walks it with a tree walker,
  not a loop over `getElementsByTagName('*')`: the same elements in the
  same order, fewer calls into the page per element. A click makes that
  search on a document's first click and again before it says nothing
  changed, and the change journal makes it before every `ax` an agent
  reads and on the read after an action. On a page of 60,000 elements
  with 40 roots (Chrome 158, timed inside the page) it takes 6.1 ms
  instead of 8.5 on a document no script walked before and 2.6 instead
  of 3.2 on one walked already; the journal's arming before the first
  read of that page took 20.1 ms instead of 29.1 by median, faster in 11
  of 12 paired runs (fresh sessions, glibc build, 4 vCPU). On a page of
  1,500 elements the walk is 0.37 ms instead of 0.48.
- A plain `ax` after a read, and the read after an action, walk the page
  for open shadow roots once instead of twice: the check of what changed
  since the last read hands the frames and roots it found to the change
  journal it arms next, in the same evaluation. The journal's walks also
  keep the list a click watches up to date, so the first click after a
  read walks only what the page inserted since. The read that primes the
  next one counts the page's elements only as far as it needs (half the
  style rules it would walk), not all of them. The output is the same
  byte for byte; on a page with two shadow roots the page counted 4 walks
  of its document for `ax`, `ax`, `click`, `ax`, where it counted 8. On a
  page of 60,051 elements with 40 roots (Chrome 158, 4 vCPU, 16 paired
  fresh sessions on one browser) the repeat `ax`'s check and arming took
  17.3 ms instead of 25.2 by median (paired -8.8 ms, 95% interval -11.1
  to -6.0, 15 of 16 faster) and the whole repeat read 69.5 instead of
  78.2; a click after two reads 160.6 instead of 171.0; the first read's
  arming 17.9 instead of 19.5. On a page of 1,516 elements the first
  read's arming is 0.70 ms slower (5.20 vs 4.68, 3 of 16 faster): the
  journal's script is 1.5 KB larger, which a renderer compiles once (a
  new tab's first arming 6.11 ms instead of 5.56, its time in the page
  3.10 vs 3.00); later documents in that tab arm in the same time.
- navigera talks to Chrome over its pipe (Linux and macOS: a session's own
  browser and the shared one) in Chrome's binary form of the protocol
  (CBOR, `--remote-debugging-pipe=cbor`) instead of JSON text. Writing a
  large answer as JSON cost Chrome more than making it: a 60,051-element
  page's DOM snapshot (14 MB) took 101 ms in the renderer and 171 ms on the
  browser's main thread to write as JSON, and 9.5 + 19.6 ms as CBOR, by
  Chrome's own trace. navigera reads the snapshot straight from the binary
  answer into its columns, a long message into one buffer of its exact
  size, and every other message into the same JSON values as before (a
  lone surrogate in page text reads as U+FFFD, as it did); the shared
  browser's host passes answers and events on as Chrome wrote them,
  renumbered in place. Locally (Chrome 158, 4 vCPU, 8 fresh sessions per
  page in each form, interleaved) the first `ax` on the shared browser
  took 517 ms instead of 814 by median on that page (8 of 8 faster), 35.3
  instead of 48.5 on a 1,000-row table (5 of 8) and 17.3 instead of 24.2
  on a 500-card listing (8 of 8), with the same output; on a browser of
  its own (`--own-browser`) 645 instead of 888 (8 of 8), 40.5 instead of
  57.0 (7 of 8) and 23.2 instead of 27.9 (8 of 8). On CI (run
  47196876508: the static Linux build and macOS 15, Chrome 158, 24 fresh
  sessions per page on each build's own shared browser, the builds' order
  turned each round) the first `ax` took 527 ms instead of 790 on that
  page on Linux (24 of 24 faster) and 472 instead of 739 on macOS (23 of
  24), 34.9 instead of 49.4 and 42.2 instead of 56.7 on the table, and
  21.1 instead of 25.1 and 27.1 instead of 32.0 on the listing; a repeated
  `ax` was 3 to 5 ms faster on the listing and the large page, and on
  Linux 1.1 ms slower on the table (10.6 instead of 9.5: rendering the
  patched tree, not yet explained). A `click` just after those reads took
  longer by itself (38.5 ms instead of 25.9 on the listing on Linux): it
  starts sooner after the page loaded, and waits for the element's box to
  settle; from `goto` to the end of the click the session took as long
  (+0.4 ms, 95% -1.9..+2.7) on the listing, and 259 ms less on the large
  page. Output and screenshots were the same. `NAVIGERA_CDP_CBOR=0`
  keeps JSON. A WebSocket (`--transport ws`, Windows, `--attach`) still
  carries JSON.
- The Moli engine now starts `moli serve --layout --realtime` (Moli
  1.1.28+, which rejects the flag before that): with realtime layout the
  probe finds Moli's layout live, so navigera takes no 1x1 screenshot
  before it reads boxes or text. Moli before 1.1.28 is started with
  `--layout` only instead, with a launch note saying so, and still works
  through the 1x1 refresh. A CDP-server engine (Moli, Obscura,
  Lightpanda) whose server process exits before it listens now fails the
  launch at once with its exit status and the last lines of its output,
  instead of waiting the full 60 s. The November 22 example from
  [issue #27](https://github.com/andrey-usa/navigera/issues/27) — a button a
  script adds, then a scroll — now reads its box at once and clicks it, and
  `getBoundingClientRect()` follows the scroll (verified locally against
  Moli 1.1.28; the Moli leg of `tests/cdp_servers.rs` passes). Measured on
  CI in [bench 45954451657](https://github.com/andrey-usa/navigera/actions/runs/45954451657)
  (median of 10, Moli 1.1.28 both arms): idle Moli CPU 0.4% vs 0.3% of one
  core, text on a 4,509-node page 12.6 vs 125.9 ms; the one loss is goto on
  the small page, 5.59 → 13.67 ms on all 10 reps.
- The static Linux binaries reserve mimalloc's memory 32 MiB at a time
  instead of 1 GiB. Every CLI call is a process, and some machines run an
  agent that spends CPU on each process mapping that much: on GitHub's
  Linux runner a daemon took 11.9 ms of CPU per call from the browser.
  Per call there, click 9.39 -> 6.33 ms, `eval` 1.62 -> 1.10 ms,
  `--version` 0.85 -> 0.62 ms, and the 2,000-row `ax` 125 -> 121 ms
  ([run 45911059272](https://github.com/andrey-usa/navigera/actions/runs/45911059272)).
- A screenshot of the viewport asks Chrome for a PNG encoded for speed:
  the same pixels in a larger file (1.2-1.4x on the pages measured, up
  to 5x on a view filled by a gradient). A 1280x720 screenshot took
  28.7 ms in [bench 45916330375](https://github.com/andrey-usa/navigera/actions/runs/45916330375)
  and 17.4 ms in [bench 45918635350](https://github.com/andrey-usa/navigera/actions/runs/45918635350)
  (Chrome DevTools MCP 18.7 ms). A full page or an element, which can be
  as large as the page, keeps the smaller encoding.
- A click finds the page's shadow roots, which it watches for what the
  click changes, in a list kept for each document: the first click in a
  document walks every element for them, as every click did before, and
  later clicks walk only what the page inserted since. Before a click
  says that nothing changed, the whole document is walked again, so a
  root attached to an element that was already there is not missed. The
  form controls a click compares are looked up once per click instead of
  at each look, and the page is no longer searched for open dialogs and
  popovers before each click: a popover that the click opens or closes
  is told by its `beforetoggle`, which fires inside the call that changes
  it, and a dialog or a `<details>` by its `open` attribute. A later click
  on a page of 60,051 elements and 40 open shadow roots took 57.70 ms
  before and 50.89 ms after, on one runner (agent-browser 79.61 ms;
  [bench 45942016287](https://github.com/andrey-usa/navigera/actions/runs/45942016287)).
- The heading and status messages an action's history entry records,
  and the form controls a click compares, come from an index kept for
  each document: the first action in a document queries it whole, as
  every action did before, and later ones look only at what the page
  inserted, removed or changed `role` or `aria-live` on since; each
  query was a pass over the whole document. An engine whose DOM observer
  misses a change is queried whole every time. On one runner, a later
  click on the 60,051-element page took 76.50 ms before and 71.34 ms
  after (agent-browser 91.78 ms), the first click there 95.16 and
  91.95 ms (agent-browser 99.56), and a click on the small listing page
  11.77 and 10.47 ms (agent-browser 7.71)
  ([bench 45946428618](https://github.com/andrey-usa/navigera/actions/runs/45946428618)).
- A click makes two round trips to the page fewer. The page's timers and
  DOM changes start being counted for the click with the first command
  of its look at the element instead of one before it, and the press
  still waits until that has happened. The URL, title, heading and
  status messages its answer reports are read with its last look at
  where the press arrived, when nothing has crossed the connection
  since; a click that navigates, logs, fetches or opens anything reads
  them again after it, as before. On a fast runner the saving is inside
  the noise: click 7.93 and 8.23 ms before and after, a click that
  submits 5.98 and 5.21, the large page's later click 46.60 and 46.59
  ([bench 45984473497](https://github.com/andrey-usa/navigera/actions/runs/45984473497));
  on a slower machine each of the two took 0.6-0.7 ms.
- navigera's page functions are sent to a document once: the first call
  keeps the function on an object only navigera holds, and later calls
  run that same function, warm, by name. Before, the second call sent
  the text again (the click's was 53 KB) and asked for it as an object,
  whose answer carries the whole source, ahead of the click's own mouse
  events. The scripts also leave out comment lines, blank lines and
  indentation, stripped when navigera is compiled (the click's is now
  about 30 KB). On one runner, against the build before, in two
  documents of five clicks each, each of the first three clicks was
  faster in both: the second 7.5 and 7.3 ms vs 14.5 and 12.8, the first
  15.7 and 18.1 vs 23.0 and 20.9. Over all ten the median is 7.8 vs
  9.8 ms (agent-browser 7.8), a difference inside that run's noise, and
  no other action's median moved beyond it
  ([bench 46175896970](https://github.com/andrey-usa/navigera/actions/runs/46175896970)).
  The first click of a document is still slower than agent-browser's
  (10.1 and 13.4 ms there).
- A `start` whose session server is not listening after 60 s gives the
  last 20 lines of the session's log with its path, as one whose server
  exits during startup does; it gave only the path. With
  `NAVIGERA_VERBOSE` set the log also says how long the browser took to
  start, and how long a launch with a sandbox took to fail before
  navigera tried again without one.

- A scoped `ax` read no longer reads the whole page first. It rendered
  the full tree and cut the scope out of it, which made a scoped read of
  the bench's listing 117-125 ms slower than reading the page whole. The
  read is now rooted at the scope node and lazy: it makes only the tree
  nodes the scoped answer reaches, as the whole-page read already did.
  The scoped answer is the same, byte for byte (a unit test holds the
  lazy and eager scoped reads to identical bytes), and on the bench's
  listing a scoped read of `#list` now returns no more than the whole
  read (1,149 vs 1,172 bytes at the default limit; 40,601 vs 40,618 in
  full). On CI (Windows, Chrome, the bench's page_c through axc.py) the
  reads took 98.52 and 110.80 ms warm after a 944.48 ms cold read.

### Fixed

- A shared browser whose directory was removed closes. When the
  directory holding its socket went (a test's temp dir, a temp cleaner),
  no session could reach the browser again, yet its host and browser
  stayed up until killed: after the grace period the host looked for a
  lock file that no longer existed and tried again, every 250 ms. A host
  with no session now checks that its socket is still the one it made,
  and if not, closes at once. Once the directory is made again a new host
  can be at the same paths: the old host no longer removes that host's
  socket and pid file on its way out (it did, so the next session found
  no browser to join and started a second one).
- `ax` on Firefox, Safari and WebDriver servers shows what a page's open
  shadow roots hold. The page's snapshot listed each shadow root as a
  node of its own, which the tree builder never shows, so a shadow host's
  whole shadow tree was left out (a web component's buttons, links and
  text), and with it the light children its slots show. It now lists the
  flat tree, as Chrome's snapshot does: a host's children are its shadow
  root's, each marked with the root's type, and a slot's are the nodes
  assigned to it. On a page with a shadow root and a slot the snapshot is
  node for node Chrome's own capture (Chrome 153), and the bench's
  largest page now shows the parts of it in shadow roots.
- A screencast's `ms` is never shorter than its last frame's time. Chrome
  stamps each frame by its own clock, which ran up to 10 ms ahead of
  navigera's when the frame arrived, so a frame that came just before
  `screencast stop` was timed after the recording's end.
- `text` (and `text --selector`) leaves out nothing an open shadow root
  shows: a custom element's content, a root inside a root, a slot's light
  child in the slot's place. The browsers' `innerText` has none of it, on
  Chrome as on Lightpanda; a page with no open shadow root reads as before.
  The cost, timed in the page per call (Chrome, local, 9 calls each): the
  search for roots walks every element, 4-5 ms on the bench's
  60,051-element page and about 0.1 ms on 2,000 elements. With roots, the
  elements on the way to them are walked and the rest read by their own
  `innerText`; a long list with a few custom elements in it is read by one
  `innerText` with each card's text put in its place, and the function is
  kept in the page so later calls run it warm. The bench's large page with
  40 roots reads in 16-19 ms (24-26 ms on the first calls in a document)
  against 12-13 for the bare `innerText`; reading each row on its own took
  19-29 ms every call. After a document's first `text`, the reader is
  called by name instead of being sent again (9 KB a call). End to end, a
  `text` call costs more than before shadow roots were read
  ([run 46124046488](https://github.com/andrey-usa/navigera/actions/runs/46124046488),
  static builds as released, on one runner, median of 150 calls each): the
  large page 19.4 -> 24.9 ms on Chrome and 9.4 -> 17.9 ms on Lightpanda,
  where finding the roots means visiting all 60,051 elements (no faster
  walk was found on either engine); a 2,000-element page with no root
  2.2 -> 2.3 and 2.0 -> 2.3 ms.
- A navigation the browser refuses names that browser: on Lightpanda the
  unsafe-port error said "Chrome refuses to open that port".
- `network` over chromedriver 158's WebDriver BiDi could list a redirect's
  target with the redirect's status (`302` for a page that answered
  `200 OK`), about once in 400 redirects on macOS: chromium-bidi 17 gives
  the target the redirect's late raw response when the server spells its
  header `Location`. A redirect status that comes with a reason phrase of
  no redirect ("OK", "Not Found") now lists the phrase's status until a
  later hop of the request shows it did redirect. HTTP/2 has no phrase,
  so there the mix-up can remain; Chrome 159 fixes it at the source.
- A browser's answer of more than 16 MiB over a WebSocket (an engine that
  is its own CDP server, an attached browser, WebDriver BiDi) ended the
  connection, and the session read as "the browser is gone": Lightpanda
  sends a large page's tree as one frame (30.6 MB for a page of 60,051
  elements). Every such connection now reads messages up to 256 MiB, in
  one frame or several; a larger one still closes it, and the session's
  log (over WebDriver BiDi, the command's error) says how large it was
  and how to read a part of the page instead.
- Chrome's pipe (the default on Linux and macOS) and the shared browser's
  socket had no bound: a message whose end never came was kept in memory
  for as long as bytes kept coming. They are bounded as a WebSocket is: a
  message over 256 MiB closes the connection, a command still waiting is
  answered "the connection to the browser closed" at once, and the
  session's log says why and how to read a part of the page instead; the
  shared browser's host drops a client that sends one and says so in its
  log. Reading the pipe also stopped moving the rest of a read once per
  message in it: on the framing alone (local, best of 15), a burst of
  200,000 events of about 370 bytes takes 15 ms instead of 99 when they
  come 64 KiB at a time and 580 when they come 256 KiB at a time; a 6 MB
  capture takes the same 1 ms.
- `quit --close-browser` on a `--profile` session could answer while
  Chrome was still writing the profile down. It waited for the DevTools
  port to close, which happens early in a shutdown, and for
  `SingletonLock`, which Chrome removes before it writes its cookies and
  which Windows doesn't have. A `--from` that copied the profile right
  after copied it without its cookies (Linux,
  [run 45770033413](https://github.com/andrey-usa/navigera/actions/runs/45770033413);
  Windows, [run 45709982704](https://github.com/andrey-usa/navigera/actions/runs/45709982704))
  or failed with "Default\\Network is in use" (Windows, 3 of 30 runs in
  [run 45770126034](https://github.com/andrey-usa/navigera/actions/runs/45770126034)).
  It now waits for the browser process to end: on Linux and macOS the
  process `SingletonLock` named, on Windows the `lockfile` Chrome holds
  until its process ends. When the browser is still there 15 s after it
  was asked to close, `quit` says so instead of answering `closed`;
  `show` and `hide` on a `--profile` session wait the same way before
  they start it again.

## [0.18.0] - 2026-11-25

### Added

- A submit click the browser holds back because fields fail their checks
  (`required`, `pattern`, `type=email`, ...) says so in `not_submitted`:
  the first three fields by the name a person reads (label, else
  placeholder, else a selector), each with the browser's own message, and
  how many more. The click used to answer a plain ok, which an agent read
  as sent. Enter in a form's field says the same, on Chrome's engines
  and the WebDriver ones.

- `--engine obscura` and `--engine moli` (experimental): two more
  headless engines that are their own CDP server, started as
  `obscura serve --allow-private-network` and `moli serve --layout` on a
  free port, the binary from `$OBSCURA_BIN` / `$MOLI_BIN`, `PATH` or
  `--chromium`. Unlike Lightpanda both open tabs and contexts and lay pages
  out, so they take Chrome's paths (popups, downloads, the click checks);
  each session gets a browser of its own, as Lightpanda's does. `status`
  names the engine. Tested on Obscura 0.2.7 and Moli 1.1.27
  ([run 44971507816](https://github.com/andrey-usa/navigera/actions/runs/44971507816))
  with `tests/cdp_servers.rs` (navigation, the tree and its refs, fill,
  a keyboard-submitted sign-in the server records, a checkbox, a select,
  tabs, a screenshot, the server gone after `quit`); CI's new `engine moli`
  job runs it on Moli's newest stable release on every push. What differs from
  Chrome is in docs/navigera.md: on Obscura, a press stops at a shadow
  host (navigera clicks inside one from the page, below); Moli 1.1.27 lays a page out again only for a screenshot
  (navigera takes a 1x1 one when the page changed, below).

- Lightpanda is back in CI (out since 1.0.3 broke the drag test):
  the `engine lightpanda` job runs tests/lightpanda.rs and Lightpanda's leg
  of tests/commands.rs on its newest stable release. 1.0.5 fixed the
  layout bug behind it (the drag fixture's track at left 0); on 1.0.3
  and 1.0.4 the drag test expects that bug's answer, and only there.

### Changed

- Enter in a form's field no longer waits the 150 ms navigation grace
  when no navigation can follow: the page handled the submit (a
  single-page app's form), the form's checks held it back, or the field is
  a textarea (a new line). It is watched as a submit click is; a submit
  the page lets go, or one it can't tell, is waited for as before. On
  Chrome's engines (the WebDriver ones already did).

- MCP: every tool on `tools/list` declares the four annotations
  (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`),
  so a client can tell a read (`browser_snapshot`, `browser_wait_for`,
  `browser_more`) from an action a page may turn into a submit, a delete
  or a message (`browser_click`, `browser_fill`, `browser_type`,
  `browser_press_key`, `browser_select_option`, `browser_evaluate`,
  `browser_run`), and ask before it. Only the reads said anything before.
  The tool formats of the model APIs have no field for them; the mock
  model of `bench/ide-eval` now reports whether an agent passed them on.
- MCP: seven tool descriptions say when to use the tool and what to use
  instead: `browser_fill` against `browser_type`, `browser_select_option`
  for custom dropdowns (ARIA comboboxes) as well as `<select>`,
  `browser_scroll` (clicks need no scrolling first), `browser_navigate`
  (back, forward and reload are `browser_history`), `browser_evaluate`,
  and `browser_more`, which now names all 13 tools it lists
  (`browser_handle_dialog`, `browser_webmcp_list` and `browser_webmcp_call`
  were missing; a test holds it to the list). An empty `required` is left
  out of a schema. What the model reads of `tools/list` is 7,937 bytes
  (7,677 in 0.16.0), under the 8,000 the tests hold it to; `browser_more`
  answers 10,325 bytes (10,435).

### Fixed

- On Obscura, an `eval` with an effect could have it twice. navigera tries
  an `eval` as a read first, under V8's side-effect check
  (`throwOnSideEffect`), and Obscura 0.2.7 reads no such check and runs the
  script: a `fetch` POST, which returns a promise, went out twice (the
  check, then the awaited read: two webhooks from one `eval` in the agent
  eval's `api` task, 3 of 3 runs,
  [run 45018633839](https://github.com/andrey-usa/navigera/actions/runs/45018633839)),
  and an effect with no promise was answered as a read, with nothing
  settled after it. navigera now asks each browser once whether it refuses
  a side effect there (a write to the global `undefined`, which is not
  writable, so it changes nothing where it runs) and where it does not,
  every `eval` runs as an action, as on Lightpanda. Chrome and Moli refuse
  it, and their reads stay reads.
- `status` in a `fork` of an Obscura or Moli session said engine `chrome`.
- On Obscura, `dialog` changed nothing and no dialog was reported: Obscura
  0.2.7's `confirm()` answers false and `prompt()` null at once, with no
  dialog event, so an accepted "Place order?" was dismissed without a word.
  navigera puts its own `alert`, `confirm` and `prompt` in each tab's
  documents there, which answer as `dialog` says and report each dialog as
  on Chrome. Which engines need them is asked once per browser, and only of
  an engine that is its own CDP server: one whose `confirm` is the
  browser's own (not a constructor) opens no dialog for it (1.3-2.5 ms for
  Chrome 153's behind a proxy that hides its dialog events, as Obscura
  does), any other is called once and watched for the dialog event. CI's
  `engine` jobs check the answers and the reports on Obscura 0.2.7 and
  Moli 1.1.27 ([run 45052209468](https://github.com/andrey-usa/navigera/actions/runs/45052209468)).
- On Moli, content a page's script added after the first look could not
  be clicked, waited for or read: Moli 1.1.27 keeps the layout it builds at
  the first geometry read until a screenshot, so a late button had no box
  (`no box on screen`), `wait --text` and `wait --selector` never saw it,
  and `text` read it empty. Nothing else it answers over CDP lays the page
  out again (`Emulation.setScrollbarsHidden`, `Page.getLayoutMetrics` and
  evals don't). navigera asks each browser it starts as a CDP server once
  whether a box added after a read gets a width, and where only a
  screenshot gives it one, takes a 1x1 screenshot before it reads boxes or
  text (an element op, `text`, `ax`, `eval`, each 100 ms of a `wait`),
  only when a document (the page's or a same-origin frame's), its DOM, its
  scroll or its viewport changed since the last one: it costs a layout of the whole page, 1.7 ms on 19 nodes and 157 ms
  on 4,505 on Moli 1.1.27, where a whole-page shot takes 56 / 236 ms
  ([run 45055641714](https://github.com/andrey-usa/navigera/actions/runs/45055641714)).
  Chrome takes no extra step. The scripted agent eval on Moli went from
  9/21 to 21/21 ([run 45057911369](https://github.com/andrey-usa/navigera/actions/runs/45057911369)).
- On Obscura, `ax` showed nothing of what a shadow root or an iframe
  holds: Obscura 0.2.7's accessibility tree is the top document's light
  DOM only, and it answers the top document's tree for any frame, so the
  cart's coupon field and the support page's form were missing. navigera
  asks each browser it starts as a CDP server once whether a button in an
  open shadow root is in its tree, and where it is not, lists what open
  shadow roots and same-origin frames hold after the tree, from the page and
  without refs, as on Lightpanda (`--text` reaches them). Chrome takes no
  extra step. The walk takes 0.1 ms on the support page and 0.7 ms on
  4,506 elements in Chrome 153's V8 (behind a proxy that answers the tree
  as Obscura does); both checked on Obscura 0.2.7 and Moli 1.1.27
  ([run 45312041662](https://github.com/andrey-usa/navigera/actions/runs/45312041662)).
- On Lightpanda, a click on an element that was disabled for the moment
  (a "Load more" reading "Loading…") went to it at once, did nothing, and
  counted: the wait for it to be enabled ended with the wait for it to stop
  moving, which is none on an engine with no layout. It is the element
  wait now, as on Chrome; `click --until-gone --max 2` loaded one page
  there instead of two.
- `click --until-gone` on Lightpanda went on to its limit (50 clicks) on a
  button that had stopped changing anything: navigera does not watch what
  Lightpanda's clicks change. It compares the page (its text, form values
  and URL, hashed in the page) before a click and once what the click
  fetched has landed, and stops at the click that changed nothing.
- `ax` on an engine whose `Accessibility.getRootAXNode` answers without a
  node (Obscura 0.2.7 answers `{}`) printed an empty page: it reads the
  whole tree then, and a root node with no title and no URL gets the
  page's own in the header and for the links the tree prints.

- A screenshot of an element or of a full page that Chrome answered after
  400 ms was asked for a second time while the first was out. Chrome keeps
  the emulation it finds to put back after a capture, so the second put the
  first one's back: the tab stayed emulated, and later screenshots of the
  next pages showed them 1,500 px down, blank white (`screenshot --annotate`
  came back without its labels). Seen on macOS with a just-launched Chrome,
  where an element shot can take that long: blank in 44 of 89 runs with an
  element shot before a navigation, each with that shot over 400 ms, and in
  0 of 121 without ([run 45213089403](https://github.com/andrey-usa/navigera/actions/runs/45213089403)).
  Only a viewport capture with no device override is asked for again now
  (after `$NAVIGERA_SCREENSHOT_RESEND_MS`, default 400), for a capture
  Chrome loses while the page replaces its document.

- On Obscura, a click on an element inside a shadow root reached the host:
  Obscura 0.2.7 sends every mouse event to `document.elementFromPoint`,
  which is the shadow host, so the element's own handler never ran (the
  eval site's coupon: no discount, the agent eval's purchase task 0/3).
  navigera asks each engine it starts as a CDP server once, with a button
  in a shadow root on its first tab; where the press stops at the host, the
  click's events for an element inside one come from the page.

### Behaviour changes

- `--engine` (and `$NAVIGERA_ENGINE`) takes chrome, lightpanda, obscura,
  moli, firefox, safari or safari-preview, in any letter case. A misspelled
  or unknown name used to start Chrome without a word; it is refused now,
  and `--engine Firefox` is Firefox where it was Chrome.

- A client that asks before a destructive MCP tool may stop asking before
  `browser_navigate` and `browser_scroll`: they now say they destroy
  nothing. Left unsaid, a client had to assume they might.

## [0.17.0] - 2026-11-21

### Added

- `network` on Firefox and the other WebDriver BiDi engines: the requests
  of the session's tabs in the same list as on Chrome (`#n METHOD STATUS
  type url size time`), with `--filter`, `--type`, `--failed`, `--since`,
  `--clear` and `--har`; a redirect is two entries, as on Chrome; a status
  shows once the response starts, the size and time once it ends (over
  chromedriver, which gives every event of a request its start time, the
  time is the fetch's own, to the end of its headers). A response body
  (`network <n>`, `--body-file`) and the bodies in a HAR come from what
  the browser kept (`network.addDataCollector`, up to 10 MiB a response),
  and so does a request's body (`post_data`, a HAR's `postData`: BiDi's
  events carry only its size), 16 KiB of it as on Chrome, where the
  browser keeps request bodies (chromedriver 147 does; a body over 10 MiB
  it does not keep); where it does not, `network <n>` says so, and a GET
  has none (chromedriver gives the GET after a 303 the POST's size). In a Firefox you attached to, only navigera's own
  tabs are listened to: its window, a tab `tab-new` opened, and a tab one
  of its pages opened, from when navigera hears of that tab (a request it
  sent before is not listed); a tab's bodies go when it closes,
  however it closes (Firefox keeps what a collector collected until it is
  removed: on Firefox 160 a closed tab's 1 MiB body could still be read).
  The log starts at the session's first `network`, which says so, not at
  launch: a browser that sends request events does work for each request
  a page makes, and every goto waited for it, the log read or not (a page
  of 300 images, median of 30 loads in fresh sessions: Firefox 581.5 ms
  with the events from launch, 190.5 without, 0.16.0 182.8; chromedriver
  over BiDi 367.8, 273.4 and 270.1;
  [run 44921449861](https://github.com/andrey-usa/navigera/actions/runs/44921449861),
  which also found the bodies kept, the reading of the events and the log
  costing no time measurable there). Against 0.16.0 that goto is now 0.97x
  on Firefox and 0.99x over chromedriver's BiDi, and 539.5 / 396.7 ms with
  the log on (medians of 20,
  [run 44923122326](https://github.com/andrey-usa/navigera/actions/runs/44923122326)).
  Run `network` once before the load you want to see.
  Classic WebDriver still has no request list and says so.
- `screencast start <dir>` / `screencast stop` on Firefox and the other
  WebDriver BiDi engines (a WebDriver server with `--bidi`, chromedriver):
  the same frames (`frame-NNNNN.jpg` with their times) and player as on
  Chrome, and the recording follows the session from tab to tab. BiDi
  sends no frames when the page changes, so navigera asks for a JPEG
  screenshot of the viewport on the session's own connection, while its
  commands run (a browser answers one sent behind a pending evaluate or
  navigation: Firefox 160 in 44 ms behind a 1 s evaluate) and between
  them: a screenshot that shows what the last frame showed is dropped, and
  while the page stays still the screenshots space out from every 100 ms
  to one a second, so a still page costs one screenshot a second where
  Chrome's costs none. Frames are the viewport's size (`--size` is
  refused; `set viewport` sizes them). `stop` waits 10 s at most, and a
  recording that kept no frame says why. Not on classic WebDriver, which
  says so.

### Fixed

- `network` kept and printed a request's URL and headers whole, however
  long: navigera kept all a page sent (Chrome sends a URL of up to 2 MiB,
  and a tab keeps 1000 requests), and one `network` printed a same-origin
  URL whole, 100 lines of it by default. The log now keeps 16 KiB of a
  URL, of a request's body and of a request's or a response's headers, in
  bytes, what says what was cut included (a body kept 16 Ki characters, up
  to 64 KiB; a URL a server accepts, 8 KiB by default, is kept whole; so
  is a body Chrome's event leaves out, asked of the browser after it (a
  Blob, or a form with a file, of any size), which `network <n>` printed
  whole and a HAR left out); what was cut says
  how much, and a `navigera-left-out` header counts the headers left out.
  So an entry's URL, body and headers keep 64 KiB at most and a tab's
  under 64 MiB, each in a buffer of its own length (a cut URL's was twice
  it). The list shows 200 characters of every URL, on the page's origin
  too (`network <n>` has the rest). On every engine.
- On Firefox and over WebDriver BiDi, a request a `route` rule holds and
  a dialog waited out `wait <ms>` and each pause of `wait --selector`,
  `--text`, `--url` and `--js`, and in `serve` the time until the next
  command: nothing read the browser's connection meanwhile. They are
  answered as they come now.
- `network <n>` and `network --har` gave a request that redirected the
  body of the hop it led to: a redirect's hops share the request's id, and
  the browser keeps one body per id, the last hop's. A hop that redirected
  now has no body (its HAR entry carries none), and `network <n>` names
  the hop that has it. On every engine.
- `route` in a Firefox you attached to held the requests of the tabs the
  session had when the first rule was set only: a tab opened after it, by
  `tab-new` or by one of its pages, went past the rules. Each is held from
  when navigera hears of it.

## [0.16.0] - 2026-11-20

### Added

- `set locale`, `set timezone`, `set media dark|light`, `set ua` and
  `set offline` on the WebDriver BiDi engines (Firefox, experimental):
  WebDriver BiDi's `emulation` commands, for every tab of the session and
  the tabs it opens later; in a Firefox you attached to, for its own tabs
  only. `set device <name>` there sets the device's viewport, pixel ratio
  and user agent, and says that touch, `<meta name=viewport>` and a mobile
  layout are not emulated. `set geo <lat> <lon>` sets the position and
  grants the geolocation permission to the page's origin, and to each
  origin the session's tabs go to after it (a redirect's target, Firefox
  140 on, and a tab the page opens too), never to the whole profile; `set
  geo off` takes each grant back. In a Firefox you attached to that has a
  window it grants none: a grant there is the origin's in your whole
  profile, so a tab of yours on that origin could read where you are
  without asking; a page asks you, as without navigera, and the answer
  says so. In a headless one the session's end takes each grant back too,
  and each origin gets back the setting it had when navigera could read
  it: the page's own at `set geo` (a site blocked there stays blocked,
  also when a navigation lands while it is read), else asking, as
  WebDriver BiDi cannot read a permission. A `set geo` whose read of the
  page fails, or whose grant for it fails, says why, leaves no grant (one
  a navigation got meanwhile is taken back too) and the next one grants. `set media print`,
  `reduced-motion` and `forced-colors`, and the settings Firefox does not
  emulate (`cpu`, `network`), say to run with `--engine chrome`. Classic WebDriver
  (Safari) has no emulation and says so; its `set device` takes a device
  without a user agent of its own (Laptop, Desktop), sizing the window, and
  `set device off`.
- `downloads` (`--clear`, `--json`, `--dir <path>`) and `wait --download
  [<glob>]` on the WebDriver BiDi engines (Firefox): the files the
  session's pages download, from BiDi's download events, with the path and
  size of each finished one; `wait --download` reads the browser's events
  until one finishes, as on Chrome, and a canceled one is an error. In a
  Firefox you attached to, `--dir` is refused (it would change where every
  tab of it saves). Classic WebDriver says it has no downloads.

### Changed

- Fewer words for an agent to read: a link to a part of the page itself
  shows `url=#/active`, not the page's path again, and in compact output
  `check` / `uncheck` say `ok` when they flipped the box, as a click does,
  and `{"changed":false}` when it was already so (was
  `{"changed":true,"checked":true}`).

- One process fewer per Chrome on Linux and Windows: the network service
  runs in the browser process, as navigera's launch flags meant it to (they
  named the feature `NetworkServiceInProcess`; Chromium calls it
  `NetworkServiceInProcess2`, so the flag did nothing). macOS keeps it
  apart: only there does Chrome sandbox that process by default. So does a machine whose administrator
  turned that sandbox on with the `NetworkServiceSandboxEnabled` policy
  (a managed policy file on Linux, the registry on Windows, for Chrome,
  Chromium, Edge or Brave): Chrome applies it only to a network service in a
  process of its own. Edge, Chrome for Testing and chrome-headless-shell
  run it unsandboxed by default too (Edge 157 on Linux and Windows), and get
  the same; a test asks the browser on every CI machine whether the service
  would have had a sandbox.

### Fixed

- `{"op":"reset"}` over `serve` (and the JSON a program sends a session
  server) is `reset`, as the command is named everywhere else: only
  `Reset` was taken, so the name the manual gives was refused as an
  unknown op. `Reset` still works.
- `set geo` in your own Chrome (`--attach`, `--auto-connect`) no longer
  grants the location permission there: Chrome's grant is the browser's,
  not a site's, so every site in your own tabs could read where you are
  without asking until navigera quit, and `set geo off` left it (Chrome
  153: two sites open in the user's tabs went from `prompt` to `granted`).
  In a browser with a window `set geo` sets the position in navigera's
  tabs, and its answer says a page asks you; `set permissions grant
  geolocation` grants it when you want. A browser navigera started, or a
  headless one you attached to, still gets the grant; `set geo off` now
  takes it back (a page could read the browser's own position after it),
  and `reset` keeps it in the new context (a page there read `error 1`,
  denied, not the position set).
- `set device off` and `set viewport off` answer once the page has its own
  viewport back, on Chrome and the WebDriver engines: the browser gives it
  back after it answers, so a read or a screenshot right after could still
  get the device's size (7 in 12 fresh sessions locally on Chrome 153, and
  7 in 10 through chromedriver over BiDi; after a phone, its screen size in
  7 in 20; 0 after). The wait is in the page and ends as soon as its width,
  height and pixel ratio are its own again, or after 1 s (a window resized
  while the device was set has other values to come back to).
- `set viewport` and `set device` over WebDriver BiDi (Firefox, and a
  WebDriver server with `--bidi`) size every open tab of the session, as on
  Chrome and as the manual says, not only the current one: `off` from a
  second tab left the first at the size set.
- `set viewport off` over classic WebDriver gives the window back the size
  it had before `set viewport` (it maximized the window: 800x457 against
  780x437 in a headless chromedriver), each window it sized: `off` from
  a window the page opened (a popup) gave that one the first window's size
  and left the first at the size set. A failed `off` can be asked again.
- The user agent around `set device` is the one set last, in the open tab
  and in each new one, on Chrome and Firefox alike. On Chrome, `set device
  off` left the device's user agent in the tabs already open (a reload
  still said iPhone), and after `set device <phone>` then `set ua <string>`
  a tab opened later had the phone's again; on Firefox, `set device Laptop`
  (a device with no user agent of its own) and `set device off` wiped an
  earlier `set ua`. Now a device without one, and `set device off`, take
  back only a user agent a device set. And `set viewport` after a device
  turns the device's touch off in the open tabs, as in tabs opened later
  (Chrome).
- `press Enter` on a link to a fragment of the page (a hash-routed app's
  `#/completed`, or a bare `#`) answers once the page has handled `hashchange`, as a
  click on it has since this release: a read right after the press saw the
  old view (25 in 39 locally, 0 after). No round trip more for any other key
  or element. The same on the WebDriver engines, for a click and for Enter:
  through chromedriver over classic WebDriver a read right after saw the old
  view 11 to 18 times in 24 (Linux, macOS, Windows); Firefox and Safari
  already saw the new one. The wait is in the page, up to 250 ms, and only
  when the URL changed in its fragment.
- A script run by its `#!` line that reads an answer through a subshell
  (`out=$(navigera ...)`) was taken for two processes sharing the session:
  its commands said "another process used this session" and to give each
  agent its own `-s` name. The script and its subshells carry the script's
  name, each with a pid of its own; a process whose program is a shell is
  now passed over as the shells are, up to the caller (Linux).
- A click on a button under a loading overlay was refused as covered on
  a second visit to the page: a request that once took over a second (a
  slow search or save) was taken for a long poll on every later
  visit, and its overlay for a cover that stays (`click --text "Cancel"`
  suggested). Requests to such URLs now count while a click waits on an
  overlay, as on the first visit; they still hold no read. And once the
  fetches an overlay waited on are in, the click looks once more: the
  page takes it away in a task after the response, which a loaded
  machine runs late (as a macOS CI runner did).
  A cover with controls that stays is still reported after a second.
- `wait --download` answered with the newest finished download however
  old: after one download, a click and `wait --download` gave the earlier
  file at once (the second still coming), and an earlier canceled download
  failed the wait for a newer one. Now each wait takes the oldest matching
  download that no earlier wait took, and waits for it to finish; a
  canceled one fails only its own wait, and the next takes the one after
  it. A wait that finds nothing names the files earlier waits took. On
  Chrome and the WebDriver BiDi engines (Firefox).
- A click on a link to a fragment of the page (a hash-routed app's
  `#/completed`) answered before the page's `hashchange` listeners ran:
  the browser fires `hashchange` in a task of its own after the URL
  changed, and a command right after the click (`eval`, `ax`, `get text`)
  often read the old view with the new URL (a report on 0.15.0: 6 reads in
  20 on a TodoMVC-style page). The click now answers once the page has
  handled `hashchange`, up to 250 ms; a URL a script pushes, which gets no
  `hashchange`, waits for nothing. On Chrome.
- A click on a page that had just loaded, before the page wired the
  element up, was not sent again when the page wired it a moment after
  the press but before navigera looked at what had listened (a timer on a
  loaded machine): the new listener passed for one that heard the click,
  and the click said it did nothing. What listened is now counted in the
  page as each event of the press arrives, so such a click is sent again
  once the page wires the element, as when it wires it later. On Chrome.
- A lone UTF-16 surrogate in a page (half of an emoji pair, as a script
  that cuts text by length can leave) made `ax`, `text` and `eval` on
  Chrome wait for their timeout and fail: Chrome sends it as
  `\ud800`, which JSON in UTF-8 cannot hold, and the whole answer was
  dropped; on the WebDriver engines (Firefox, Safari, chromedriver) the
  page's own `JSON.stringify` writes it the same way and the command
  failed. It now comes back as U+FFFD at once on every engine, and the
  clickables `ax` finds by style on such a page are kept. One case is
  left: an `eval` value that holds one does not cross chromedriver or
  safaridriver themselves (chromedriver over BiDi never answers;
  safaridriver calls it an invalid argument); over classic chromedriver
  the error now says to return it with `.toWellFormed()`. Firefox's own
  server carries it. An answer navigera cannot read
  at all now fails its command at once, saying so, instead of at the
  timeout.

### Performance

- `text` on Chrome (the whole page, `--selector`, `--grep`) brings a big
  text with any character outside ASCII back as the base64 of its UTF-8.
  Chrome writes each such character as a six-byte escape and leaves its
  fast path for the whole text, so one curly quote or accented letter
  made a page's text several times slower to read. ASCII text, and text
  under 16,384 characters, come back as before; Chrome before 140 (no
  `Uint8Array.prototype.toBase64`), or a page that replaced it or
  `TextEncoder`, too, a text that starts like navigera's own mark
  included. `text --grep` on 2.8 MB of
  accented text in 20,000 lines: 115.5 ms in 0.15.0, 74.6 ms now; the
  same page in plain ASCII 39.4 ms then, 42.2 ms now (the check for a
  character outside ASCII), on one runner, medians of 20
  ([run 44362320763](https://github.com/andrey-usa/navigera/actions/runs/44362320763)).

## [0.15.0] - 2026-11-17

### Behaviour changes

- On the WebDriver engines (experimental), `wait` for text, an element,
  a URL or a condition that never comes gives up after the element wait
  (5 s, or `--timeout-ms`), as on Chrome; it waited the navigation
  timeout (35 s on Firefox), and its error now says how to wait longer.

- `scroll` on the WebDriver engines (experimental) answers where the
  page is, `scrollY`, `scrollHeight` and `viewport`, as on Chrome and as
  the reference says, and scrolls 800 px unless told (it was 600).

- `eval` took a SyntaxError that the code threw as it ran for source
  that did not parse, and tried the next form: `eval "() =>
  document.querySelector('a[')"` answered `{}` instead of the invalid
  selector's error, and statements that threw one (`JSON.parse` of bad
  text) ran a second time before their error was reported, which was
  then the wrong one. Only source that does not parse goes on to the
  next form now, on every engine (Chrome and Firefox tell them apart by
  the stack only code that ran has; over classic WebDriver the page
  parses the forms first and runs one). Source that parses in no form
  is reported with the error of the text as written.

### Added

- A privacy policy and terms of use for navigera and its Claude Code
  plugin, on the docs site (Project) and linked from the plugin's README:
  navigera collects nothing, and is provided as is.

- `scroll down`, `scroll up` (each with an optional number of pixels,
  800 unless given) and `scroll top|bottom`: the words agents write,
  the same as `--by` and `--to`. They were taken for a selector and
  failed after the 5 s element wait; an element named so is
  `--selector down`.

- `ax --grep` on the WebDriver engines (experimental): the lines of the
  page's tree with the words, under their containers, as on Chrome (it
  said "not on the firefox engine yet").

- `--attach` and `--auto-connect` find Vivaldi, Opera and, on macOS, Arc
  by their default profiles, after Chrome, Chromium, Edge and Brave:
  `--attach vivaldi`, `--attach opera`, `--attach arc`. `--from` and
  `navigera profiles` take the same names. The MCP server refuses their
  own pages (`vivaldi:`, `opera:`, `arc:`) as it does `chrome:`.

- `--attach firefox` (experimental): a running Firefox started with
  `firefox --remote-debugging-port` is worked in over WebDriver BiDi and
  left running. navigera finds it by the file its remote agent keeps in
  the profile (`WebDriverBiDiServer.json`), then on port 9222; `--engine
  firefox --attach <port>`, `host:port` or `ws://…` names one. It opens
  a window of its own and acts, listens and answers dialogs only there:
  your tabs are not listed and stay as they are. A tab its page opens
  (a link with a target, `window.open`) is its own too: listed, switched
  to, and closed with the session. The frames in its tabs are heard
  with them: a frame's console lines and dialogs. When no Firefox
  serves BiDi the error says how to start one that does.

- `pdf` on the WebDriver engines (experimental): the browser's own print,
  over BiDi (`--engine firefox`) and over a WebDriver server's print
  command. safaridriver has none, and the error says so.

- More ops on the WebDriver engines (experimental; `--engine firefox`,
  `--engine safari`, `--webdriver`): `upload` (BiDi's `input.setFiles`,
  or the file paths sent to the input over classic WebDriver), `drag`
  (a `draggable` source gets the drag events in the page, any other a
  held mouse), `mouse` (move, down, up, click, wheel), `keydown` and
  `keyup` (a button or key stays held between commands), `storage`, and
  `set viewport` (BiDi sets the viewport; classic WebDriver sizes the
  window until the viewport fits). `init-script` runs over BiDi, as a
  preload script; classic WebDriver has none, and the error says so.
  The `webdriver` workflow runs them on Firefox, Safari and chromedriver
  over both protocols.

- `route` and `unroute` over WebDriver BiDi (experimental; `--engine
  firefox`, `--bidi`): a request whose URL matches a rule's glob is
  answered with the rule's response (`--status`, `--body`,
  `--body-file`, `--header`), aborted (`--abort`) or replayed from a HAR
  (`--har`), as on Chrome; `route` lists the rules with their hits.
  While a rule is set, every request of the session's tabs is held until
  navigera has looked at it: a session (`start`, `-s`) and the MCP
  server look between commands too, `serve` on stdin only while a
  command runs. `--modify` is Chrome's only, and classic WebDriver
  cannot see requests: both say so.

### Changed

- `ax` on Firefox (experimental) takes 40% less time: 36.8 to 22.0 ms
  on the per-op bench's page of 500 cards, against 0.14.1 on one runner
  (Firefox 160, median of 20; [run 44142518208](https://github.com/andrey-usa/navigera/actions/runs/44142518208)), the same tree byte for byte.
  navigera's page scripts run through `script.evaluate` with their
  arguments written in, not `script.callFunction`, whose functions
  Firefox runs with every global they name looked up the slow way; and
  the snapshot's function is kept in the page after its first run
  there, so a later `ax` on the same document does not start it cold.

- `click` and `dblclick` on the WebDriver engines (experimental) wait
  for a navigation only when the click planned one, as on Chrome. The
  page is asked what it made of the click: a link or a submit button
  loads a new document unless the page cancels it (a router's link, a
  form a script sends, a form that fails validation), and a script that
  navigates is seen through the Navigation API. Every click waited a
  fixed 30 ms over BiDi and 50 ms over classic WebDriver for a
  navigation to announce itself. A click that stays on the page,
  against 0.14.1 on one runner (medians of 20; [run 44142518208](https://github.com/andrey-usa/navigera/actions/runs/44142518208)): Firefox 52.4 to
  8.0 ms, chromedriver 38.1 to 7.3 ms over BiDi and 70.7 to 32.2 ms over
  classic WebDriver (Chrome 157). Where the page cannot
  say (no Navigation API, or a listener that hides the click), the
  click waits as before; where it says a navigation is planned, the
  click waits for it to start for up to 150 ms, as on Chrome (30 ms was
  too short for chromedriver on a macOS runner: a button that submits a
  form by script answered with the page it was leaving, or failed with
  "Cannot find context"). `fill` and `select` there read the page's URL
  and title in the call that sets the value, and over BiDi every op
  reads the page's state and the tab list in one round trip, not two.
  `check` and `uncheck` click the same way. `press Enter` asks the page
  too (a form it submits, a link it follows); any other key, and text
  typed without a line break, cannot load a document and are not
  watched for one, as on Chrome. `ax` there reads each element's style
  once (a text node asked for its parent's again): the same snapshot in
  less time; `ax` on that page through chromedriver takes 48.0 ms where
  it took 58.5 over BiDi, 32.0 where it took 33.8 over classic WebDriver
  (same [run 44142518208](https://github.com/andrey-usa/navigera/actions/runs/44142518208)).

- `ax --grep` prints a match with what it belongs to: a match inside a
  table row or a list item of up to 12 lines comes with all of it (the
  other cells of the row; a search result's title above the snippet that
  matched), where only the matching line was printed under bare `row:`
  and `listitem:` lines. `--limit 1` can so print a second match of the
  same row.
- `ax` prints a search engine's result link by the page it goes to:
  Bing's `/ck/a?…&u=…`, Google's `/url?q=…` and DuckDuckGo's `/l/?uddg=…`
  are decoded in `url=`, so `ax --grep nodejs.org` finds a result by its
  site (it found none of Bing's), and a results page's tree is smaller:
  each result's link is its site's address, not the engine's redirect.
  `get attr <ref> href` still gives the link as the page has it.
- `ax` shows a name, value or text up to a fifth over its limit whole
  (180 characters for a name, 360 for text): a 168-character function
  signature was cut 18 characters short, with a note about as long as
  the cut.

- `--engine safari`: when safaridriver gives up on a Safari that was slow
  to start ("timed out while connecting to a Safari instance"), the
  session is asked for once more instead of failing the start.

- The README's title is the navigera wordmark from the brand sheet
  (`assets/brand/`, light and dark), and so is the documentation site's
  home page; every page of the site has the N beside its title and as its
  favicon. The documentation as agents read it (llms-full.txt, each page's
  markdown) keeps the title as text and leaves out lines that are only
  images: the wordmark and the badges.

- `text --grep` and `ax --grep` lowercase the page's text once, into one
  buffer, and search it whole with a vectorized substring search, where
  each line was copied and searched by itself; the replies are the same.
  `text --grep` on a page of 2.8 MB in 20,000 lines takes 47.3 ms where
  it took 52.9, against 0.14.1 on one runner (Chrome 157, median of 20;
  [run 44142518208](https://github.com/andrey-usa/navigera/actions/runs/44142518208)). With accented letters on every line it is not faster there
  (132.9 ms against 123.0; 128.5 against 139.6 on another machine): the
  search is a few milliseconds of that command, and the rest, which such
  a page makes more than twice as long, is what to make faster next.

### Security

- `--allow-domains` with `--engine firefox`, `--engine safari` or
  `--webdriver` (experimental since 0.14.0) started a session that no
  list held: the list is kept by Chrome's request interception, and the
  WebDriver engines never read it. They now refuse to start with one,
  and say to use `--engine chrome`.

- `--engine firefox` checks a site's certificate, as Chrome does. The
  Firefox navigera starts was told to accept any certificate
  (`acceptInsecureCerts`), so a page behind a forged or expired one
  loaded without a word. For a test site without a valid certificate:
  `--capabilities '{"acceptInsecureCerts":true}'`.

- `--webdriver` and `--engine safari`: a WebDriver server's answer takes
  memory only as it arrives, and one of more than 32 million values is
  refused before it is parsed. A server that named a size and sent
  nothing cost up to 256 MB, and an answer made of small values grew to
  sixteen times its size in memory.

### Fixed

- On the WebDriver engines (experimental), `eval` takes the forms it
  takes on Chrome: an arrow function is called (`eval "() =>
  document.title"` answered `[function]`), and statements with `await`
  and `return` run as a function's body (Firefox said "return not in
  function"). Over BiDi, statements without `return` answer their last
  expression, as on Chrome.

- `--engine safari` (experimental): a safaridriver that exits before it
  serves is started again on another port, three tries in all (it exited
  once with status 1 at a session that followed another one at once),
  and when it keeps exiting the error quotes what it printed last.

- On the WebDriver engines (experimental), a click after the page had
  opened a tab (a link with `target=_blank`, `window.open`) took 5
  seconds with chromedriver over classic WebDriver: the new tab came to
  the front, and the driver waited for a frame the session's tab, now
  behind it, never drew. The session's tab is brought back to the front
  when its page opens another (`browsingContext.activate` over BiDi,
  the browser's own command through a Chromium driver): 5,070.9 to
  32.3 ms against 0.14.1 on one runner (Chrome 157, median of 20;
  [run 44142518208](https://github.com/andrey-usa/navigera/actions/runs/44142518208)).
  A click that opens a tab is watched as before, so the answer counts
  the new tab.

- `ax --grep` searches names and texts whole. It searched the tree as
  `ax` prints it, so words past a name's 150th character or a text's
  300th were never found, and a matching name came back cut. A long
  matching line is shown from its start, then around the match, with its
  ref.
- `ax --grep` and `text --grep` read a query written as a regular
  expression (`nodejs\.org`: a backslash before punctuation) without its
  backslashes when it matches nothing as written: `--grep 'nodejs\.org'` found nothing on a
  page full of `nodejs.org`.

- `eval` over a WebDriver server (classic WebDriver) runs several
  statements on chromedriver too: its syntax error for the expression
  form ("Unexpected token") was not recognized, so the script failed
  instead of running as statements.

- A command on a named session was sometimes told "another command was
  running on this session" when none was: the one before it had its
  answer, and its process had not yet been seen to hang up. Seen on a
  busy machine, with one process run right after another. A session
  now counts as free from the moment a command is over, a moment taken
  before its answer is sent (taken after, a caller that read the answer
  could still connect "before" it).

- `ax --grep` and `text --grep` with a word that starts with a character
  of three or four bytes (`--grep 日本語`, an emoji) crashed navigera
  before it reached the page: the reader of grep's own `-A2` style flags
  cut such a word in the middle of its first character. The nightly
  fuzzer found it; in every release since `--grep` learned those flags.
- `screenshot --annotate` could hand back the page without its labels
  on macOS: 1 capture in 100 there, with the labels' frame painted on
  time ([run 43971629669](https://github.com/andrey-usa/navigera/actions/runs/43971629669)). navigera now reads one pixel
  of an outline from the PNG (the image is inflated only down to that
  pixel's row), takes the capture again up to
  three times when the outline is not there, and fails with an error
  that says so when it still is not, instead of handing over an image
  that claims labels it does not show. Not cured: in [run
  43973457667](https://github.com/andrey-usa/navigera/actions/runs/43973457667) (300 repeats) the one bad session stayed without labels through all
  three retakes, so it is not a single late frame; the cause is open.
  It also waits up to 2 s, not 250 ms, for the labels' frame on a
  visible page, and the session log says when a frame was late or a
  capture retaken.
- A WebDriver server (`--webdriver`, safaridriver) that sends its answer
  a few bytes at a time is given up on when the request's timeout has
  passed; the timeout counted each read, so such an answer could hold a
  command for as long as it kept coming.
- `--attach` to an address that is not a DevTools endpoint: an HTTP answer
  over 16 MB, or one still arriving after 30 s, is an error that says so.
  Before, navigera read whatever the server sent, for as long as it sent.
- `navigera profiles` on Linux lists Chrome Dev once: `dev` and `canary`
  share a directory there and were listed as two browsers.
- Claude Code plugin: `plugin.json` names its icon (`icon`), the key
  Anthropic's directory reads the listing's icon from; the file alone was
  not enough. The plugin's README says how to install on Claude Code
  before 2.1.275, and names the two requests Chrome itself makes to
  Google at a start.
- The skill names no environment variables: the cloud browser's key
  (`$NAVIGERA_ATTACH`), the two-factor secret (`navigera totp`), the
  default session, the proxy and the Chrome path are left to `navigera
  help`. The plugin directory holds a plugin whose instructions read a
  secret from the user's environment for a reviewer.

## [0.14.1] - 2026-11-15

### Added

- The agent eval runs Claude Code too (`run.py --agent claude`): each tool
  as a Claude Code user gets it (navigera's plugin, agent-browser's own
  skill), with the same tasks, prompt and checks; in the workflow as
  `agent: claude` with the main environment's `ANTHROPIC_API_KEY`, or
  through OpenRouter with `endpoint: openrouter` and its key. The
  eval workflows install agent-browser 0.43.0, its latest release (was
  0.42.0). See docs/agent-eval.md.

### Changed

- `ax --grep` and `text --grep` read grep's own spellings, as agents write
  them: `-i`, `-E`, `-F` and `-n` around the query (letter case never
  mattered, and lines come numbered), `-A`, `-B`, `-C N` (the context of
  `text --grep`; `ax --grep` shows containers instead), and alternation
  (`a\|b`, `a|b`) when the query as written is nowhere. `--grep -i word`
  searched for "-i" and failed on `word`. Seen in Claude Code runs of the
  agent eval, one failed command each.
- `ax --grep` takes a scope (`ax --selector main --grep return`): the
  lines of that part of the page that mention it. The two together were
  refused as a usage error, and in a `batch` nothing ran.
- A `--selector` that is one ARIA role word the tree prints and no HTML
  element's name (`banner`, `navigation`, `contentinfo`, `heading`,
  `listitem`, …) is read as `--role`. `ax --selector banner`, after reading
  `- banner:` in the tree, waited out the element wait (5 s) for CSS that
  can match nothing, then failed.
- An `eval` whose `fetch` fails says why and what to do: another origin's
  CORS refused the page's request, or the network did (`network --failed`
  says which), and `http <METHOD> <url>` sends it from outside the page,
  signed in with the browser's cookies. Agents calling a site's API that
  way used to read help pages until they found `http`.
- A click held back by a cover names the cover's controls as commands to
  run (`` `click --text "Accept all"` ``), not only by name: an agent told
  just the name gave up instead of looking up its ref.
- The Claude Code plugin carries a version, navigera's own, bumped with it
  at each release: a plugin user stays on the skill of the release the
  install script fetches until the next release (with no version, every
  commit to the default branch was an update). `claude plugin validate
  --strict` passes.
- The Claude Code plugin has an icon (`skills/.claude-plugin/icon.png`).

### Fixed

- `install.sh` in Git Bash, the shell Claude Code runs commands in on
  Windows (and in MSYS2 or Cygwin), installs the Windows release binary,
  into the directory `install.ps1` uses. It used to say there was no
  prebuilt binary and ask for a Rust toolchain, so the skill's setup line
  sent an agent on Windows to a source build. A CI job runs it there.
- When the directory `install.sh` installed into is not on `PATH` (as
  `~/.local/bin` is not on macOS), its note names the full path to run as
  well: an agent's shell keeps no `export` from one command to the next,
  so "run: export PATH=…" alone left its next `navigera` not found.

## [0.14.0] - 2026-11-14

### Added

- Firefox, Safari and any WebDriver server, experimental: `--engine
  firefox` (WebDriver BiDi), `--engine safari` or `safari-preview`
  (safaridriver on macOS), and `--webdriver <url>` with `--capabilities
  <json>` and `--bidi`. `ax` prints the same tree as on Chrome: the page
  is read in its own JavaScript into the columns of Chrome's DOM
  snapshot. The core ops work; an op only Chrome has names the engine to
  use. A new `webdriver` workflow runs one scenario on Firefox, Safari
  and chromedriver over both protocols.

- `cdp`: any command of the Chrome DevTools Protocol, for what no
  navigera command covers (a performance trace, coverage, animations
  paused, an issue report): `navigera cdp Animation.setPlaybackRate
  '{"playbackRate":0}'` sends it on the active tab (`--browser`: on the
  browser's own connection) and prints Chrome's answer. `--listen
  Network.*` collects the events so named for `--for` ms after it.
  `--list` reads the running browser's own protocol: its domains, a
  domain's commands, events and types, or one of them with its
  parameters (Chrome 153: 58 domains, 664 commands, 233 events). A
  shared browser runs over a pipe, which serves no protocol, so its
  executable is started once more with a port to read it, once per
  session, and the answer kept in memory. The few commands that would
  cut navigera off from its tabs are refused with what to use instead
  (`Page.disable`, `Browser.close`, `Target.detachFromTarget`), so are
  all of them in a session with `--allow-domains`, and over MCP unless
  the server runs with `NAVIGERA_MCP_ALLOW_CDP=1`.

### Security

- `--webdriver <url>`: an answer whose status line or headers never end,
  or whose chunk size overstates what follows, is an error that names
  the limit it passed (64 KB of headers, 256 MB of body). Before, such
  an answer took memory until the server stopped sending. Found reading
  the new client before its first release; a unit test feeds it each
  shape.

- The WebDriver engines, read once more before their first release:
  - `ax` checks the snapshot the page's own script made before it
    indexes by it (a page can change the built-ins that script uses): a
    capture whose columns disagree is "the page's snapshot does not hold
    together", with what to try, instead of a crash.
  - A BiDi endpoint is shown without its user, key or query (`--bidi`
    on a grid whose `webSocketUrl` carries a token), in errors and in
    `status`; such an endpoint's host is now read past the key.
  - Firefox and a driver navigera started end with a session that failed
    half-way (a refused capability; Safari's Remote Automation off).
  - Firefox's output is read to its end whatever its bytes, a line in
    pieces of 64 KB; `console` reads at most 1000 waiting entries, keeps
    the newest 1000 and 16 KB of each.
  - Downloads a page starts in a Firefox navigera launched go into that
    session's own profile directory, not the user's Downloads.
  - "no Firefox found" no longer names an `install-browser firefox`
    that does not exist yet.

## [0.13.1] - 2026-11-13

### Changed

- A browser navigera starts makes two fewer requests to Google at every
  start, whatever page was asked for: the list of on-device AI models
  from the update server (`update.googleapis.com`, sent although
  component updates are off: `OptimizationGuideManifestBroker` is now
  off, and no model was ever downloaded anyway; Chrome 154 to 156 have
  no switch for it and still ask) and, headless, whether
  the user may use the address bar's AI mode
  (`www.google.com/async/folae`, twice: `AimEnabled` is off, a visible
  window keeps its address bar as it is). A test reads Chrome's own net
  log for these and for the time request 0.13.0 turned off. Still sent,
  and no feature of Chrome 153 turns either off (each of its feature
  names was switched off in turn): the account list
  (`accounts.google.com/ListAccounts`) and the messaging check-in and
  registration (`android.clients.google.com`).

### Fixed

- `sessions` on Windows could count another session's browser as a
  session's own memory (225 MiB for a session on a shared browser, in a
  CI run): Windows keeps a process's parent id after that parent exits
  and gives the id to the next process it starts. A process younger
  than the one its parent id now names is no longer counted below it.

## [0.13.0] - 2026-11-13

### Added

- A Claude Code plugin: `/plugin install navigera --marketplace andrey-usa/navigera`
  adds the skill to every session. The plugin folder is `skills/` (its
  manifest, a README and the skill; no hooks, no MCP server, no scripts)
  and the repository is its own marketplace
  (`.claude-plugin/marketplace.json`). A test keeps the two files in
  agreement.

### Changed

- navigera's own page scripts (finding the element and clicking, filling
  or hovering it; arming, checking and reading the change journal) are
  called with the target and the values as arguments, not written into
  the script text. Text that carried a selector, a value or a journal id
  was new to V8 on every call, and parsing 20-40 KB of it again cost
  2-4 ms each time; the same text is compiled once. The document's
  global object is asked for once per document; one from a document
  since replaced is refused by Chrome before anything runs, and asked
  for again. `NAVIGERA_CONST_CALLS=0` writes the values into the text as
  before, to compare against; Lightpanda is unchanged. On CI's runner,
  same run, against the commit before (bench run [43438627853](https://github.com/andrey-usa/navigera/actions/runs/43438627853)):
  no gain there, inside the spread (`fill` 5.9 and 5.9 ms, `click` 11.1
  and 12.1, the fill, fill, click, read batch 27.8 and 28.8): V8 parses
  fast on that machine and the bench repeats one selector. The gain is
  on a slower machine and for a caller whose selector or value is new
  each call.
- A page script a document calls a second time is kept there as a
  function object and called by its id from then on: no text is sent,
  hashed or looked up (a 40 KB function sent as text cost about 0.8 ms
  a call even when V8 had it compiled). A page acted on once pays
  nothing for it. With the round trips below, on CI's runner, same
  run, against the commit before them all (bench run [43491069940](https://github.com/andrey-usa/navigera/actions/runs/43491069940)):
  the fill, fill, click, read batch 39.4 to 26.3 ms, `fill` 7.1 to 6.9,
  `click` 13.9 to 13.2, a submitting click 13.1 to 10.5 (same output).
- An action makes fewer round trips to the browser; each cost about half
  a millisecond whatever it did. A click after a look: 20 commands to
  13; a fill: 6 to 5. The press's arrival, the navigation's verdict and
  the first look at what changed come back together; the URL, the
  title and what the page says for the history entry are one read; the
  journal's prime is written ahead of the action and read when its
  answer is wanted; a patched read asks for the document's listeners
  with the node count, keeps the document between reads, asks for the
  changed roots behind the delta read and describes them all at once;
  object releases are not waited for; the turn of the page's event loop
  a change report waits for is asked for ahead of the state read and
  shares its round trip. Measured with the kept functions above (bench
  run [43491069940](https://github.com/andrey-usa/navigera/actions/runs/43491069940)); the batch's output is the same.
- A browser navigera starts no longer asks Google for the time
  (`clients2.google.com/time`) nor opens a connection to the search
  engine (`www.google.com`) at every start, whatever page was asked
  for: `NetworkTimeServiceQuerying` and `PreconnectToSearch` are off.
  Read from Chrome's own net log (`--log-net-log`) on a local page,
  Chrome 153. Still sent by the browser itself at a start, each to be
  switched off once a flag that does it is found: the account list
  (`accounts.google.com/ListAccounts`), a messaging check-in
  (`android.clients.google.com/checkin`), a component update check
  (`update.googleapis.com`) and the search engine's AI mode
  eligibility (`www.google.com/async/folae`).
- A click on a page where nothing can move the element no longer waits
  a frame to see that its box holds still: the top document, loaded
  with its fonts and images, unchanged for 100 ms, no short timer
  queued since the action was armed, nothing animating, and no scroll
  needed. After an action that repainted (a field filled just before,
  in a `batch`) that frame was a whole refresh interval away. Any other
  page waits as before, and a press that lands on something else is
  still held back and sent again. On CI's runner, same run, against
  the commit before, the page rested 150 ms (bench run [43393635223](https://github.com/andrey-usa/navigera/actions/runs/43393635223)):
  the bench's fill, fill, click, read batch 60.6 to 44.1 ms median. A
  page that changed 5 ms earlier is not still, and waits as before.
  Not on macOS, where a browser whose page has been still a while is
  slow to draw its next frame: the wait took that delay before the
  press, and without it the page's own INP counted it (a button with
  no handler read 304 and 328 ms in `vitals`, in 2 of 7 CI runs).
- A browser navigera starts gets two more flags,
  `--disable-search-engine-choice-screen` and
  `--hide-crash-restore-bubble`: a visible window no longer shows the
  search engine choice of a fresh profile or the "restore pages?"
  bubble over the page. A headless start is as fast as before.
- The operations bench rests the page 150 ms after each state reset,
  for every tool, untimed: an agent's call comes a model turn after
  the page last changed, not 5 ms after.
- A compact `batch` spends fewer round trips on work it repeats per step:
  a step whose report is owed to a later one no longer waits a turn of
  the page's event loop for a request it may have started (the last
  action settles once); the history entry takes the page's URL from the
  result the op already read; a click after a fill skips the journal
  prime the page would answer at once; and the crash record re-lists
  the browser's tabs only when a tab opened, closed, or navigated (a
  `pushState` counts). The same four steps on the 500-card page: 48 to
  39 CDP commands, the JSON batch 33 to 26; on CI's runner, same run,
  against the commit before (bench run [43369682011](https://github.com/andrey-usa/navigera/actions/runs/43369682011)): 53.2 to 46.4 ms
  median.
  The report, the history, and the crash record read the same.
- `fill` checks that a field can be typed into and fills it in one call
  to the page instead of two, when the field is ready at once. A field
  that is not ready yet (hidden, disabled, read-only) is waited for as
  before and found again after the wait, since a page can replace a
  field as it enables it. On CI's runner, same run, against the commit
  before (bench run [43383430698](https://github.com/andrey-usa/navigera/actions/runs/43383430698)): one `fill` 7.3 to 6.2 ms; the
  bench's fill, fill, click, read batch flat (58.7 and 59.3 ms).

### Fixed

- After a shared browser crashed, a tab could be reopened at the page
  it had left: the record of the tabs' URLs was renewed when a
  navigation was requested or started loading but not when it
  committed, which is when the tab's URL changes, and it was read
  before the event watcher had caught up with the connection. A
  command that ran while a slow form POST was on its way kept the old
  URL for good. The stamp now also moves at the commit, and while the
  watcher is behind the tabs are listed again instead of trusted
  (waiting for it would slow every command). The form POST crash
  test, six copies at once: 3 of 48 failed before (the tab came back
  at the earlier page), 0 of 60 after. Not in a release: the record was renewed
  on every command up to 0.12.0.
- `webmcp-call` on Chrome 159 calls the tool by the id its registration
  has there, not by name: Chrome 159 deprecates the name, which calls
  whichever tool holds it when the command arrives, and a page may have
  replaced the tool since `webmcp-list` showed it. A tool the page took
  away is dropped from the list by that id too. Older Chrome, which has
  no id, is called by name as before.

## [0.12.0] - 2026-11-12

### Added

- `http [METHOD] <url> [--json … | --body … | --form k=v] [--header …]`
  (MCP: a `browser_run` step `{"op": "http", …}`): one request outside
  the page with the cookies the browser holds for its URL, HttpOnly ones
  included and never printed; the cookies the answers set go into the
  browser. For an API the page can't call: another origin without CORS,
  or a POST a link can't make. Redirects are followed one hop at a time,
  each checked against `--allow-domains`; an `Authorization` or `Cookie`
  header written for the first URL is not sent on to another origin, and
  an answer can set cookies only for its own host or a parent of it, as
  in a browser. In the agent eval's `api` task
  (DeepSeek-V4.1-Flash), 56 runs with it against 32 without (runs
  43173307176 and 43239617655 without; 43173999730, 43239662822 and
  43250943497 with): used in 43 of 56; median turns 14 to 13 and wall
  time 37 to 31 s, both 95% intervals clear of zero; tokens -11% and
  estimated cost -6%, inside the noise; the session id in the model's
  context in 12 of 32 runs without, 6 of 56 with. Alone, the confirmation
  run on this build (24 runs) shows -1 turn with an interval touching
  zero. The binary grows 0.4 MB (the TLS stack was already in it).
- `--attach wss://…` behind a proxy: the connection goes through
  `$HTTPS_PROXY` (or `$ALL_PROXY`) as an HTTP CONNECT tunnel, by curl's
  rules (`$NO_PROXY` skips it; credentials in the proxy's URL,
  percent-encoded, sent as Basic auth and never shown). A proxy that
  wants credentials, turns them down or refuses the tunnel says so; an
  `https://` or SOCKS proxy is refused, not bypassed.
- `click <target> --until-gone [--max <n>]` (JSON and MCP `until_gone`):
  a list behind a "Load more" button in one call. It clicks again while
  the element is there, shown and enabled and each click changes the
  page, at most 50 clicks: it follows the element it clicked first (a
  button that reads "Loading…" between pages is still the one), lets what
  each click fetched land, waits while it is disabled and the page is
  loading, and stops when the element is gone, hidden or stays disabled,
  a click changes nothing or opens another page, or at the limit;
  `clicks` and `stopped` say how many and why. In llm-bench's catalog task
  a model wrote an `eval` loop of clicks and sleeps instead, got a wrong
  count, and spent five turns checking it.

- `ax --grep "<words>"`: the lines of the page's tree that mention the
  words, each under the containers it sits in, with refs to act on. On
  MDN's element index the lines for `<dialog>` are 0.6 KB of a 93 KB
  tree; an agent that knows a word of an element's name gets its ref
  without reading the page.
- `text --grep "<words>"`: the passages of the page's text that mention
  the words, each with the lines around it (`--context`, 1) and its line
  number, the first five (`--limit`) with a count of the rest. One call
  and a few hundred bytes for one fact from a long page, where an agent
  otherwise reads the page or writes `eval` after `eval`. Several words
  match in any order when the phrase is nowhere; with `--selector`, inside
  that element. MCP: `browser_snapshot` takes `grep`.
  With this and `ax --grep`, an agent (DeepSeek-V4.1-Flash, 8 sessions a
  task and build) finding one fact from a large docs index took 6 and 7
  model turns where the build before took 10.5 and 13.5, at 44% and 65%
  less estimated cost and 57% and 65% less time; small-page tasks did not
  change (runs [42978179657](https://github.com/andrey-usa/navigera/actions/runs/42978179657) before,
  [42978184533](https://github.com/andrey-usa/navigera/actions/runs/42978184533) after).

### Changed

- In a compact `batch`, actions one right after another report once, at
  the last of them: what they changed together since the last look. Each
  used to report its own change, reading the page again each time, and a
  change one step made and the next undid cost two lines that said
  nothing. Two fills, a click and an `eval` on a 500-card page after a
  look (40 runs each, interleaved, local release build, Chrome 153):
  median 64.0 to 46.8 ms, output 74 to 16 bytes. A step that starts a
  request still reports at once, as does one followed by a read or a
  wait; entries alone (fill, type, select, check) report as before; when
  the last action fails, what the ones before it changed is still said.
  The page read once after the run equals a full read on 41 trap pages
  in three batch shapes.
- The MCP tool list says `readOnlyHint` only for the tools that read
  (`false` is the protocol's default): 200 bytes less of every session's
  context, with `until_gone` on `browser_click` added.
- Glama's image of the MCP server needs no settings: its build reads a
  page through `navigera mcp` with no browser variable set, using the
  chrome-headless-shell it installed, and fails if that does not work, so
  the listing no longer asks for a browser path or a decision-model key.
- `text --selector` prints the element's text as it reads (`innerText`),
  as `text` with no selector does for the whole page: a list reads as one
  item a line, where its `textContent` ran the items together into one
  word. An element that is not rendered (hidden, a script holding JSON,
  or any element on Lightpanda) still gives its `textContent`.

### Fixed

- On Chrome 159 (beta as of 2026-11-12) every `eval` that only reads
  ran as an action: V8 there refuses a side-effect-free evaluation that
  also asks to await its result unless the result is a promise (`1+1`
  was refused), so the read was run again the action's way, which arms
  the page and counts as a change for the next report. A read is now
  asked for without the wait, and only a result that is a promise is
  asked for again with it. Same answers on Chrome 153 and 159; the full
  suite passes on both (373 tests).
- `click <ref> --until-gone` on a button that removes itself (a cookie
  banner's "Accept all") never returned, and the session answered no
  command after it: once the element was gone the loop looked for its
  successor by reading the ref again, which finds the same element, and
  went round for good. A ref has no successor; a locator's new element
  must differ from the old one and turn up within the wait. Found by the
  agent eval (an agent's 900 s run timed out on it); now one click,
  `stopped: the element is gone`, in 0.2 s.
- `--attach wss://…` connects: the DevTools client was built without TLS,
  so every browser in the cloud (their endpoints are `wss://`) failed with
  "TLS support not compiled in". It now speaks TLS (rustls with ring, the
  certificate checked against the system's store; on Linux the system
  bundle or `$SSL_CERT_FILE`), and an untrusted certificate, a refused key
  (401/403) or an endpoint that isn't one (404) each say what to do. The
  binary grows 1.3 MB (5.9 to 7.2 MB, 0.67 MB more compressed). An
  `https://` address given to `--attach` is refused with the fix.
- A shared browser's crash restores the cookies and localStorage of a
  session whose last snapshot failed: a tab slower than the snapshot's
  300 ms limit (a loaded machine) ended the snapshots until the next
  command, and the crash found none ("a snapshot none was taken"). A
  failed one is tried again while the session is idle, three times. A
  client that polled the session (`status` every 200 ms) kept the
  snapshot from ever running; now it runs when it is due whatever comes
  in, and `status` does not count as a command. `status` says how old
  the snapshot is (`storage_snapshot_ms`).
- `--selector`, `--frame` or `--gone` with nothing after it says why: an
  unquoted `#` starts a shell comment, so `--selector #items` reached
  navigera as `--selector`. The error now says to quote the selector.
- An `--attach` endpoint that is not a browser's own (a page's
  `/devtools/page/…` URL, a relay answering in its place) failed with
  `createTarget: no targetId`; the error now says what the endpoint is
  not and which URL to give.
- `screenshot --annotate` could come back without its labels: the capture
  was asked for before the browser had painted them (seen once on a busy
  macOS runner, ci 43302903354). The labels are now painted before the
  capture is taken.

### Security

- `state save` and `network --har` wrote their file readable by every
  account on the machine (mode 0644 under the usual umask): the saved
  cookies and storage, and a HAR's `Cookie` and `Authorization` headers.
  Both files are now their owner's alone (0600), and one already there
  loses what it granted to group and others when it is written again.
- `cookies` lists an HttpOnly cookie without its value (`--values` shows
  it; `--json` is complete, for programs). Such a cookie
  is usually a session's key: in the agent eval's `api` task, agents
  exploring with `cookies` put the session id in their own context in 5 of
  16 runs (run 43173307176 and its A/B), though none needed it. The line
  doesn't name `--values`: told how, 3 agents of 24 asked for it.
- An attach endpoint's key stays out of sight: the values in its query
  (`?apiKey=…`, `?token=…`) and any `user:password@` are shown as `***` in
  every message, the `start` note and `status`'s `endpoint` and
  `executable`; `start` gives the endpoint to its session server in the
  environment instead of on its command line, which any user of the
  machine can read (`ps`). `$NAVIGERA_ATTACH` gives `start`, `serve` and
  `mcp` the endpoint without a command line at all.
- Two files left the user's own directories for the shared temp
  directory, under names another account on the machine could guess. The
  MCP server's screenshot hand-off (`navigera-mcp-<pid>-<time>.png`) was
  readable by all until read back; Lightpanda's log
  (`lightpanda-serve-<port>.log`) was opened through a link planted at
  its name, emptying the file the link led to. Both are now in
  `navigera-<uid>` (mode 0700) and the log is never opened through a link.

### Removed

- The decision model: `find`, `--find <description>` on element commands,
  `check "<yes/no question>"`, MCP's `browser_find` and `browser_check`,
  the long-tree preview `ax` showed while a model was on, and the
  `NAVIGERA_DECIDER_KEY`, `NAVIGERA_DECIDER_URL`, `NAVIGERA_DECIDER_MODEL`,
  `NAVIGERA_FIND_MIN` and `NAVIGERA_AX_PREVIEW_BYTES` variables. Measured
  on the same tasks with and without it, it saved no model turn and cost
  more: on the two large-page tasks 1.44 and 1.36 m$ a session with it
  against 1.14 and 1.10 without, at 6 to 7 turns either way
  (DeepSeek-V4.1-Flash, run [42978184533](https://github.com/andrey-usa/navigera/actions/runs/42978184533)),
  and no gain on a model 13 times the price either (GPT-5.6 Terra, run
  [42978367965](https://github.com/andrey-usa/navigera/actions/runs/42978367965)).
  `ax --grep` and `text --grep` do the reading it was meant to save, with
  no second model, key or network call. `check <target>` still checks a
  checkbox, radio or switch. Nothing on the page leaves the machine but
  the browser's own traffic.

## [0.11.0] - 2026-11-10

### Added

- `vitals`: the current page's web vitals as the browser measured them,
  read from its own performance entries with nothing injected
  beforehand. LCP, FCP, TTFB and load in ms, CLS, and INP (the slowest
  interaction, one in 50 left out as Google counts it), each rated
  `good`, `needs-improvement` or `poor` by Google's thresholds, with the
  element behind LCP, CLS and INP as a CSS selector: what to fix. Chrome
  keeps only interactions of 104 ms or more, so when every interaction
  was quicker `inp` is `null` and `inp_under_ms` is 104.
- `passkey on`: a virtual WebAuthn authenticator in every tab, so a
  page's passkey sign-up and sign-in (`navigator.credentials.create()`
  and `.get()`) are answered with no person, phone or security key. By
  default the device's own authenticator, making discoverable passkeys
  with user verification; `--authenticator usb|nfc|ble|hybrid` makes it a
  security key or a phone. `passkey list` shows the passkeys it holds
  (never their private keys), `passkey verify off` fails the next
  ceremonies as a wrong fingerprint would, `load`, `remove`, `clear` and
  `off` do what they say. A tab opened later starts with the passkeys
  the others hold; `reset` keeps the authenticator and drops its
  passkeys.
- `screenshot` of one element: `screenshot 12 card.png` (a ref),
  `--selector`, or a locator. The element is scrolled into view, inside
  its scroll containers too, and the image is cropped to its box: a
  200x120 card was 862 bytes against the viewport's 5.9 KB. MCP:
  `browser_screenshot` takes `ref`.
- `screenshot --annotate`: each ref of a fresh `ax` read outlined and
  labelled with its number in the image, so a model that reads
  screenshots acts on what it sees by number (`click 12`). The marks are
  drawn into the page for the capture only, in a closed shadow root
  (`aria-hidden`, no pointer events), and removed after it; the next
  `ax` reads as before. MCP: `browser_screenshot` takes `annotate`.
- `state save` keeps the passkeys too, under `credentials`, in the shape
  Playwright's `credentials.get()` gives (base64url `id`, `userHandle`,
  `privateKey`, `publicKey`, with `rpId` and `signCount`), and `state
  load` puts them back: register a passkey once, sign in with it in
  every later session.
- `a11y [--selector <css>] [--tags …] [--ignore …]`: an accessibility
  audit with axe-core 4.14 (built in, Deque's MPL-2.0 engine, unmodified
  in `vendor/axe-core`), run in an isolated world so the page never sees
  a `window.axe`. The violations by rule, worst first, each with its
  first elements as refs. WCAG 2.0 to 2.2 A and AA by default. The
  script is stored deflated (652 KB as 182 KB). With the rest of this
  release, the static Linux x86_64 binary is 6.19 MB, 377 KB more than
  0.10.1's 5.82 MB ([ci run
  42723047533](https://github.com/andrey-usa/navigera/actions/runs/42723047533),
  musl job).
- `totp <ENV_NAME>`: the current code of a sign-in's authenticator app
  (RFC 6238), from the secret in that environment variable, its base32
  key or the `otpauth://` URI of the site's QR code; never from the
  command line. A code with under 3 s left waits for the next. For a
  second step: `fill --label "Authentication code" "$(navigera totp
  SHOP_TOTP)"`. SHA-1 and HMAC are written out (checked against RFC
  3174, 2202 and 6238 vectors): no new dependency.
- `set cpu <slowdown>` (`set cpu 4`; `mid-tier` is 4, `low-end` 6, as in
  Chrome DevTools) runs the page's main thread that many times slower in
  every tab, to measure or test as a phone would. `set cpu off` undoes it.

### Changed

- An `eval` that only reads is answered in one message. It is first run
  with V8's side-effect check, the way a console's eager preview runs;
  when V8 shows it changes nothing, that answer is the reply, and there
  is no after-action arm to send or put back. A write, a statement or an
  error runs as before, once: V8 stops a refused expression before its
  first side effect, a source with an assignment or a statement skips
  the try, and a source V8 refused is not tried again in that session.
  Warm `eval` against the build just before, same machine and run:
  0.335 ms against 0.457, 0.495 against 0.653 and 0.348 against 0.445 on
  three runners ([bench runs
  42874186598](https://github.com/andrey-usa/navigera/actions/runs/42874186598),
  [42874192290](https://github.com/andrey-usa/navigera/actions/runs/42874192290),
  [42874198065](https://github.com/andrey-usa/navigera/actions/runs/42874198065)).
  go-rod in the same runs: 0.250, 0.501 and 0.409 ms on Chrome; 0.225,
  0.382 and 0.232 ms on chrome-headless-shell, where navigera took
  0.297, 0.411 and 0.311 ms.
- An action spends less of its own time between the caller and the
  page. Its after-action arm is compiled once per document and then
  called (a page compiled the script on every action: about 100 us
  against 4 us to run it); a reply is found in the pipe with memchr; and
  a capture's result is cut out by its braces instead of read as JSON.
  The arm alone: warm `eval` 0.565 ms against 0.651 ms just before it,
  same machine and run ([bench run
  42782596458](https://github.com/andrey-usa/navigera/actions/runs/42782596458)).
  With everything since 0.10.1, the eval fix below included: 0.34 ms
  against 0.10.1's 0.61 ms, same machine and run ([bench run
  42863598577](https://github.com/andrey-usa/navigera/actions/runs/42863598577)).

### Fixed

- A click on a window's own Close button succeeds and goes on in the tab
  left, with a note ("this click closed its tab; tab 0 is active now"), and
  reports that tab's state rather than the closed one's (`tab 1 of 2`, no
  title). When the window's end overtook the click's own answers, the click
  failed with "the tab closed while this ran": 23 of 300 such clicks on a
  loaded 2-core machine before, 0 of 1,000 after (bitti's Electron example
  failed this way on CI). When all three mouse events of a click were
  still unanswered as the tab ended, they were taken as refused and the
  click was sent again as DOM events.
- On the shared browser, a tab another session's page opened no longer
  counts as something this session's click did: a click that changed
  nothing could report a change while another session opened popups.

- `eval` answers in one round trip to the page again. Since 0.10.0 an
  action, `eval` among them, waited for two more: one to arm the
  after-action proof before it, one to put the page's timer functions back
  before the reply. Neither answer is read, and the page runs them in the
  order they were sent, so both are now sent without waiting. A warm
  `eval` took 1.20 ms against 0.56 ms before the proof, on one machine in
  one run ([bench run
  42723530791](https://github.com/andrey-usa/navigera/actions/runs/42723530791)).
  With the fix it takes 0.49 ms against 0.10.1's 0.90 ms, again on one
  machine in one run ([bench run
  42726972697](https://github.com/andrey-usa/navigera/actions/runs/42726972697)).
  Every other action saves the second wait too. The timing gate has a
  probe for it, 200 evals timed from the caller's side: 86 ms against
  0.10.1's 172 ms ([gate run
  42726968329](https://github.com/andrey-usa/navigera/actions/runs/42726968329)).

### Security

- A malformed passkey (`passkey load`, `state load`) or authenticator
  key (`totp`) is reported by the field it is in, never by any part of
  its value: an error message no longer carries characters of a private
  key or a TOTP secret.

## [0.10.1] - 2026-11-09

### Added

- `screencast start <dir> [--quality] [--size <w>x<h>]` and `screencast
  stop`: what the tab showed, as a JPEG each time its pixels change, with
  its time; the recording follows the session from tab to tab, and `stop`
  writes `<dir>/index.html`, a player for the frames.
- `clock`: the page's time at your command. `clock install [--time <t>]
  [--paused]` fakes `Date`, `performance.now`, `setTimeout`/`setInterval`
  and `Intl.DateTimeFormat` in every document of every tab; `set` jumps
  the date, `run-for 30m` advances firing the timers due on the way in
  order, `fast-forward` jumps firing each once, `pause-at` and `resume`
  stop and restart it. A reload or a new tab goes on from where the clock
  is. navigera's own waits in the page keep real time, so a paused clock
  never stalls an action.
- `set network slow-3g|fast-3g|4g` (Chrome DevTools' presets) or `set
  network <latency ms> <down kbit/s> [<up kbit/s>]` throttles every tab;
  `navigator.connection` reports it. It and `set offline` are one
  setting: the later wins.

- An `http` feature for crates that use navigera as a library
  (`navigera::http`): one request outside the page with the cookie jar a
  browser keeps (saved and loaded in `state save`'s format), redirects
  followed with their cookies, forms, multipart uploads and query
  encoding. The client is native (ureq over rustls with ring, the
  operating system's certificates, the proxy from the environment) and
  keeps connections alive, so a local request costs about a millisecond.
  navigera's own binary doesn't build it.

### Changed

- `reset` in a browser navigera started closes the session's tabs and
  their browser context before it opens the new ones, instead of after.
  Both tabs' renderers were alive for a moment at every reset, and that
  moment was a test run's peak: 24 TodoMVC scenarios through bitti, the
  browser's peak 1,088 -> 883 MiB (median of 5), in the same time. A
  browser navigera attached to (your own, an Electron app) keeps the old
  order, so its window is never left with no tab.
- A headless browser navigera starts no longer loads the address bar's
  popups (`chrome://omnibox-popup.top-chrome/` and its AI-mode page). It
  shows no address bar, yet each window, and so each browser context
  and each `reset`, loaded them into a renderer of their own. A
  visible browser keeps them.
- `--attach localhost:9222` (a host and port without `http://`) attaches
  to that DevTools address. It was read as a user data directory and
  failed with "no DevToolsActivePort".
- `start --attach` on a headless browser someone started with a DevTools
  port says "a headless browser", not "the user's browser ... behind
  theirs", and `status` says `"headless": true`. The wait for the Allow
  prompt names no browser ("if it asks to allow the connection"): it may
  be Edge or another Chromium browser.

## [0.10.0] - 2026-11-07

### Added

- `--auto-connect` (also `--autoconnect`, and a bare `--attach`) works in
  whichever of your browsers serves remote debugging: Chrome, Chrome Beta,
  Dev and Canary, Chromium, Edge and Brave by their default profiles, then
  a browser started with `--remote-debugging-port` 9222 or 9229.
  `NAVIGERA_AUTO_CONNECT=1` does the same for every `start` and `mcp`.
  `start` says which browser it found and how many of your tabs are open.
- In your own browser `tab-list` lists your other tabs too, under
  `user_tabs`, and marks the tab you are on `current: true`: the one whose
  window has your keyboard, else the one that came on screen last.
  Windows another navigera session on the same machine opened there are
  not listed as yours.
- `tab-select current` works in the tab you are on, and `tab-select` takes
  a target id from `user_tabs`. The tab stays yours: `quit` and `reset`
  leave it open. `start --attach --tab current` starts there and opens no
  window of navigera's own. MCP: `browser_tabs` `select` takes `target`
  (an id, or `current`).
- `quit --keep-tabs` leaves navigera's own tabs open in a browser it
  attached to, the ones `reset` opened as well.

### Behaviour changes

- In a browser navigera attached to, `quit` closes the tabs navigera
  opened and leaves yours open, where it left them all. An idle or
  `--parent` shutdown does the same. The browser's last tab is never
  closed.
- navigera's window in your own browser opens behind yours, so the window
  you type in keeps the keyboard. `tab-new` there opens another such
  window, where it opened a tab in the window you used last. `tab-select`
  and `reset` there no longer bring a tab to the front: the tab you look at
  stays in front, and a tab behind it still reads, takes clicks and typing,
  and gives screenshots.
- `show` in your own browser brings the session's tab to the front for
  you and hands it to you (`quit` leaves it open), where it was refused.
- When the agent moves to one of your tabs, navigera's own window closes
  if it was never used.
- A bare `--attach` looks for any of your browsers (as `--auto-connect`),
  where it meant Chrome only; `--attach chrome` still means Chrome.

### Changed

- An action whose requests fetch data reports about 50 ms sooner. Once
  those requests are done, the wait for the page to settle ends as soon
  as the page has changed, drawn a frame and run a task with no request
  or short timer (up to 100 ms) of its own still pending; it used to wait
  out 100 ms of network quiet every time. A fetch the page chains from
  the response, at once or by such a timer, is still waited for, and one
  deferred past 100 ms still isn't, as before. In a tab that is not on
  screen (no frames there) it waits out the 100 ms as before.
- After a look, `select`, `check` and `uncheck` print only the changed
  lines when those lines already show the choice or the flipped box. They
  used to print `{"selected":["Tokyo"]}` or `{"changed":true,"checked":true}`
  above lines that said the same.

### Fixed

- In a tab that is not on screen in your own browser, an action no longer
  waits about a second before it runs. Your browser runs timers there
  about once a second, and navigera's wait for a frame before a click
  fell back to such a timer; it now waits one task of the page there.
  A click in such a tab takes about 230 ms where it took 1 s.
- `tab-list` in the default compact output printed only `{"active": n}`
  once the tab list had been printed before; it now always lists the tabs.
  MCP: `browser_tabs` `list` returned the page line without the tabs; it
  now lists them, a line each.

## [0.9.0] - 2026-11-06

### Behaviour changes

- `navigera --help` (or no arguments) now fits on one screen: 1.9 KB
  where it was 19.5 KB. It lists the commands an agent needs first, one
  line each, then the names of the rest and the flags to start with.
  `navigera help <command>` still gives a command's details, and
  `navigera help --all` the full list.
- MCP: the action tools (`browser_click`, `browser_fill`, `browser_type`,
  `browser_press_key`, `browser_select_option`, `browser_file_upload`,
  `browser_run`) return what the action changed on the page, as the
  CLI's compact output does, where they returned the full page state.
  Pass `state: true` to get the full state back. `browser_hover`,
  `browser_mouse` and `browser_scroll` still return the full state,
  because navigera doesn't track what they change.
- MCP: the default tool list has 13 tools and takes about 8 KB, down from
  16.9 KB. The 13 tools agents rarely need (hover, tabs, screenshot, file
  upload, dialog, WebMCP list and call, mouse, handoff, history, console,
  network, resize) are listed when the agent calls `browser_more`. With a
  decision model the list also has `browser_find` and `browser_check`.
- The skill is split into a 5 KB core (`SKILL.md`, 18.9 KB before) and
  eight reference files that the agent opens when it needs them: acting,
  reading, inspecting, sessions, Electron, the decision model, setup and
  troubleshooting. `install-skill` installs all of them.

### Added

- `start --allow-domains <list>` (also `$NAVIGERA_ALLOW_DOMAINS` and
  `mcp --allow-domains`) gives a session a domain allowlist. navigera
  refuses navigation and requests to any other host at the Fetch request
  stage, before any `route` rule, on every redirect hop. Entries are
  hostnames, and `*.example.com` covers the subdomains but not the domain
  itself. An empty or malformed list fails at startup. A refused
  navigation's error names the denied host and the flag, and `status`
  lists the hosts it refused. Requests are paused at the browser too, so
  a popup (`window.open`, `target=_blank`) is refused before its first
  request rather than once navigera attaches to it, and in a browser the
  session owns, a service worker's fetches are checked as well (strict
  mode). `--allow-domains-docs-only` checks top-level navigation only:
  it limits where the agent goes, and it doesn't stop data leaving the
  page. Measured limits: the policy is by hostname, not origin, and
  Chrome's Fetch doesn't intercept WebSocket handshakes, so neither mode
  stops data sent over a WebSocket, or through a service worker in a
  shared browser. `reset` keeps the policy and `reset --all` drops it.
- MCP: two tools, `browser_webmcp_list` and `browser_webmcp_call`, listed
  through `browser_more`, expose the WebMCP tools a page provides. The
  page writes those tools, so they are untrusted: calling one the page
  doesn't mark read-only needs `confirm: true`.

### Changed

- Typing into a field on a large page no longer reads the whole page to
  report. A `fill`, `type` or `insert-text` that changed nothing else the
  tree shows answers `ok` straight away (10,000 table rows: 574 to 27 ms;
  1,000 rows: 63 to 12 ms, local, Chrome 153). To know that nothing else
  changed, navigera keeps a journal in the page from the last read. It
  covers the DOM of every document and open shadow root, form values a
  script set, popovers, a script writing a style rule during the entry,
  and the style rules that depend on an element's state (`:focus`,
  `:invalid`, `:has()` and the like) in every sheet and the sheets it
  `@import`s, each checked against what it matched before the entry. When
  the journal can't rule a change out (it saw one, a style sheet comes
  from another origin, a shadow root is closed), the page is read as
  before. The report is the same either way; `NAVIGERA_CHANGE_JOURNAL=0`
  reads after every entry, to compare.
- `check`, `uncheck` and `select` on a large page skip the page read the
  same way. When the journal shows the action changed only checkboxes,
  radios or single selects, navigera rewrites just their lines as a read
  would print them (`checked`, a select's `value=` and the option marked
  `(selected)`), a radio switch and a "select all" included (10,000 table
  rows: `check` 478 to 49 ms, `select` 447 to 34 ms; 1,000 rows: 60 to
  22 ms and 46 to 9 ms; medians of 10 interleaved, local, Chrome 153).
  The page is still read as before for a select inside another control's
  label, a table cell or anything else named by its text, an option the
  line doesn't list in full, and a required radio group.
- A click on a large page reports in about the time it takes to read
  what changed, without capturing the whole page. navigera starts from
  the last read's snapshot and reads again only the subtrees the change
  journal names (10,000 table rows: a cell edited 588 to 159 ms, a row
  added 1,071 to 315 ms; 1,000 rows: 74 to 42 ms; medians of 10 and 8
  interleaved, local, Chrome 153). The journal names each element whose
  attributes, text or children changed; each control a script set; each
  element that a state-dependent rule (`:hover`, `:focus`, ...) or a rule
  reaching past its subtree (a sibling, a child's place, `:has()`) now
  styles differently; each popover, dialog and `<details>` that opened or
  closed; each element animated in what the tree reads; and each element
  that gained or lost a click listener. The page is still captured whole,
  as before, after a new style sheet, a style rule a script wrote, a
  container query, a first-letter rule, a frame or shadow root, a change
  in `<head>`, or a change bigger than an eighth of the page. The report
  is the same either way; `NAVIGERA_DELTA_READ=0` captures every time, to
  compare.
- A plain `ax` after a read or an action is patched the same way (10,000
  rows, the `ax` after a click: 652 to 58 ms; medians of 15, interleaved,
  local); `NAVIGERA_REST_PRIME=0` turns that off. Pages whose style rules
  far outnumber their elements are the exception. On a site that ships
  its whole CSS bundle, as GitHub does (26,000 to 42,000 rules), walking
  the rules for the next read costs more than the capture it saves, so a
  read leaves them to the first action, as before (github.com, first `ax`
  193 to 72 ms; medians of 5, interleaved, live). The walk also stops as
  soon as it finds more state-dependent rules than the journal can track.
- The first `ax` after a `goto` on a large page is patched too when the
  client pauses between commands, as an agent does while it reads what
  `goto` printed. During the pause the session captures the page once its
  network is quiet and keeps the snapshot, unprinted, as a read would
  (10,000 rows, first `ax` 776 to 130 ms; 1,000 rows 93 to 34 ms; medians
  of 10, interleaved, local). It does this only for a client that paused
  1 s or more before the `goto` and before most of its last three
  commands, and only for a page whose capture fits in half of the
  shortest of those pauses: Chrome can't cut a capture short, so a
  command that arrives during one waits for it. A `start` and a first
  `goto` sent together don't count against an agent's own first `goto`.
  When a page read ahead is left unread because another `goto` came
  first, reading ahead stops until an `ax` follows a `goto` again.
  `NAVIGERA_PRE_READ=0` turns it off.
- `navigera mcp` reads large pages the way the CLI does. The MCP server
  kept no change journal, so every `browser_snapshot` on a large page
  captured the whole page. Now a snapshot after an action, after another
  snapshot, or after a navigation the agent paused on is patched with
  what changed, and between calls the server reads ahead a page that a
  navigation loaded (10,000 rows: first snapshot after `browser_navigate`
  839 to 137 ms, snapshot after a click 780 to 97 ms; 1,000 rows 85 to
  30 ms; medians of 10, interleaved, client pausing 1.5 s). Tool results
  read the same as before. Between calls the server also saves the
  storage snapshot that a shared browser's crash recovery restores, which
  it never did over MCP.
- navigera's own share of building a large page's tree is smaller (10,000
  rows, from a saved snapshot: tree 85 to 51 ms, text 49 to 26 ms,
  clickable elements 34 to 20 ms). It reads the snapshot into columns
  once, indexes per-node facts by node, and uses a faster hash for maps
  keyed by node number. Most of a full read is still Chrome's capture.
- A read of a large page builds only the part of the tree it prints.
  navigera used to build the whole tree from the DOM snapshot before
  printing it, though the printer stops one line past its limit (2,000 by
  default), so on a 10,000-row table most nodes were built, named and
  indexed for nothing. Nodes are now built as the printer reaches them
  (10,000 rows, from a saved snapshot: tree and text 147 to 31 ms; a
  click's report, a cell edited 292 to 219 ms, a row added 375 to 308 ms;
  `ax` 938 to 883 ms; 1,000 rows: a click 74 to 60 ms; medians of 10
  interleaved, local, Chrome 153). The text is the same;
  `NAVIGERA_LAZY_BUILD=0` builds the whole tree first, to compare.
  Finding the clickable elements, which runs alongside, went from 37 to
  8 ms on the same snapshot (the same elements on 103 saved pages). A
  click's patch of the kept snapshot copies the subtrees it doesn't touch
  as runs of nodes: 19 to 9 ms for an edited cell.
- Actions no longer sit out fixed waits. Before saying what an action
  changed, navigera waited 50 ms for a request the action might have
  started; one turn of the page's event loop now shows whether it started
  one. A click on a link or a submit button waits for a new document only
  when the page is loading one. It used to wait up to 150 ms when a
  router or a script cancelled the navigation (single-page apps, forms a
  script submits) or the form failed validation. A click's mouse move,
  press and release go out together, with one wait for the three. What
  an action reports, and where it leaves the page, are unchanged.
- When an action puts up a placeholder ("Loading…", "Saving", a progress
  bar) for work the page starts a moment later (on a timer, the next
  frame, an effect after paint), the report waits for the page's next
  change and reads again, for up to 1.5 s. Before, the report could show
  just the placeholder, and the agent spent a turn looking again.

### Fixed

- An Electron session no longer switches to a window the app opens on its
  own right after `start`. When a second start-up window showed up late
  (on a slow machine), the first command after `start` took it as a new
  tab and made it the active one, so `ax` read that window instead of the
  main one (seen on Windows and macOS CI, about 1 run in 20). Until the
  agent acts, navigates or picks a tab, navigera now chooses among the
  app's windows as `start` does (the largest one it shows). A window the
  app opens after that still becomes the new active tab.
- `start` right after a session ended because its shared browser crashed
  a second time now makes a new session. The ending session sent its
  answer first and released its socket afterwards, so a `start` in
  between reached it on its way out, said `already_running`, and the next
  command found no session (seen on Windows, about 1 run in 30). The
  socket now goes before that answer, and a `start` that reaches a server
  leaving without an answer waits for it to go, then starts a new
  session. The same holds when the command arrived before the shared
  browser's host had dropped its connections: the host refuses requests
  to a dead browser at once, and that refusal alone ends the session.
- `ax` no longer shows content the page has hidden again behind a display
  lock: the body of a `<details>` that was opened and closed, or content
  under `content-visibility: hidden` or `hidden=until-found` after it had
  been visible. Chrome keeps the boxes of such content and its DOM
  snapshot lists them, so the tree showed text and links nobody could
  see, and a click that closed a `<details>` reported no change. Reads
  are no slower: a 10,000-row read is within 1% (interleaved, local).
- An action's report no longer lists lines that only moved across the
  line limit at the end of a cut tree. On a page longer than `ax` shows,
  opening a section above the cut reported the rows it pushed past the
  cut as removed, and closing it reported the rows it brought back as
  added.
- A click no longer removes a form `submit` or clipboard method the page
  installed while handling it. navigera removes the hooks it installs to
  watch a click only if they are still in place.
- A click no longer presses whatever took its element's place between the
  hit test and the press, such as an overlay that a mouse move or a timer
  opened just then, or an element that moves every frame. navigera keeps
  the whole press (down, up, click) from the page and presses again where
  the element is now. If it keeps missing, the click fails and says what
  it would have hit, and nothing is clicked. Before, the press clicked the
  other element and the report showed that element's change as the
  click's (3 of 40 clicks under an overlay that opened 4 to 37 ms after
  load pressed the overlay's button; 0 now). Clicks on a still page take
  as long as before.
- When the page answers a press by moving or replacing the element (a
  banner inserted above it on pointerdown, a button rendered again on
  mousedown), the click now says so in `click_missed`. The click event
  went to the parent the press and the release share, or the browser sent
  none, so the element's own handler never ran. Before, this read as a
  plain success (compact output printed `ok` for the replaced button).
  The page saw the press, so navigera doesn't press again. The check
  rides on the press-arrival check, with no extra round trip.
- A text entry on a large page reported `ok` when a script had set a
  checkbox, a radio, a select or a field's value (no DOM change, no
  event) between the `ax` and the entry, though a read showed the change.
  Form states are now recorded with the read, and if one has changed
  since, the page is read again.
- A `batch` says what its actions changed, as each action does on its
  own. With `fill` and `click` in one batch it printed only the page
  state, so the agent had to read the page again to see how the batch
  ended. Steps that changed nothing print nothing, and a batch that
  changed nothing prints `ok`. In the LLM bench the model still looks once
  more before it answers (search and form, 5 of 6 sessions each), so its
  token use didn't change (8,716 vs 8,764 per session, 6 reps, same
  window).
- `text --selector <css>` leaves out the scripts and styles inside the
  element. `text --selector body` on a page with an inline script printed
  the script's code after the text (565 characters for 78 of text on the
  bench's order form).
- A click that arrives before the page has wired up its element (a script
  that clicks right after `goto`, hydration, a handler set by a timer or
  by a script loaded after load) is sent again once the page wires it,
  where it used to report `no_effect`. On a page loaded less than 10 s
  ago, a click that changed nothing and found no click, mouse, pointer or
  touch listener on the element, its ancestors, its document or window
  (so no script of the page ran for it) waits while the page loads
  scripts or data, and up to 500 ms after the click, for a listener to
  appear, then clicks once more (`clicked_again` says how long the page
  took). A click that any listener heard is never sent again, because a
  script that recorded it may replay it later, out of sight. Goto and
  click in one batch, 3 reps each of 7 late-wiring pages (local, release,
  Chrome 153): clicked once in 0/21 runs before, 21/21 now; React 18
  `hydrateRoot` and Vue 3 SSR mounts loaded after load: clicked once. A
  handled click costs the same (40 in a batch: 16.8 vs 16.6 ms each). A
  dead button on a page that just loaded reports `no_effect` in 521 ms
  instead of 221 ms. `NAVIGERA_CLICK_AGAIN=0` turns it off.
- A wait on something only a property shows (`wait --js` on a field's
  value, focus or a checkbox, and assertions built on the same wait) ends
  when the page fires `input`, `change`, `focusin` or `focusout` for the
  change, where it used to end at the next check, up to 100 ms later. A
  wait for a field's value after a `fill` ended 97 ms after the input
  event and now ends in under 1 ms (median of 20, timed in the page,
  Chrome 156). A change a script makes without an event
  (`el.checked = true` alone) is still seen at the next check.
- A click waits for a slide that starts while it checks that the element
  holds still. A dialog that appeared during those frames and slid in
  could pass as still: a slide's first frame hasn't moved yet, and near
  the end of an ease-out slide the box moves less than a pixel a frame.
  The press then went out before the page's `transitionend` handler had
  wired the button. The click now looks again for a running animation on
  the element and its ancestors, waits for it and its end event, and
  reads again. In the sliding-modal test with six browsers at once
  (4 cores), the button was pressed before it was wired in 30 of 660 runs
  before, and in 0 of 660 now.

## [0.8.0] - 2026-11-03

### Behaviour changes

- An action says what it changed on the page, so an agent needs no look
  after it. After an `ax`, a click, fill, press, select, check, drag or
  upload that stays on the same document prints the lines of that tree
  that are new (`+`), gone (`-`) or read differently (`~`), with refs,
  read again the way that `ax` read it and after the data the action
  fetched has arrived (at most 40 lines, then a count). `ok` now means
  nothing visible changed, except that after a fill a line that newly
  shows the text just typed (the field itself, a live preview) is left
  out; before, a click that loaded results printed `ok` while the page
  was still fetching them. Compact output only:
  `--output json`, `serve` and the MCP server are unchanged.
- The tree is shorter on lists: a list item's bullet is left out and its
  text goes on its line (`- listitem: Blue Lamp`, one line where there
  were three), and a list item carries no `level` (its indentation is
  its level). Numbered markers (`1.`) stay.

### Changed

- MCP: seven tool descriptions say when to use the tool and what it
  costs (`browser_snapshot`, `browser_type`, `browser_press_key`,
  `browser_wait_for`, `browser_file_upload`, `browser_run`,
  `browser_resize`), and `glama.json` names the maintainer for the Glama
  listing.

### Fixed

- npm: `npm install -g navigera` and `npx navigera` failed on Linux and
  macOS from 0.6.5 to 0.7.1 (EACCES): the platform packages shipped the
  binary without its executable bit. The release now refuses a package
  whose binary isn't executable, and the launcher repairs one that lost
  the bit.
- A snapshot after a "Load more" waits for the page it loads again. Three
  requests to one path at a steady pace counted as polling and were not
  waited for, and an agent clicking "Load more" every few seconds is that
  pace: from the third page on, `ax` showed the "Loading…" button. A
  request that starts within a second of an action is now the action's
  own.
- The static Linux binaries (what `install.sh`, npm, pip and Homebrew
  install) peaked at 19 MB in a scripted session, against 6 MB for the
  other builds, since 0.7.1: mimalloc committed its whole arena up front
  and transparent huge pages backed it with 2 MiB pages. On a machine whose
  memory is fragmented, the first snapshot of a large page also took three
  times as long. It now commits on demand: 6 MB. Warm snapshots of very
  large pages (2,000 rows, 13,000 elements) take 3-6% longer than with
  0.7.1's build (timing gate, median of 10).

## [0.7.1] - 2026-11-02

### Behaviour changes

What a script or an agent relying on the 0.7.0 output or timing should
know:

- **The CLI prints compact output by default**, not one JSON line per
  command: an action that left the page as it was prints `ok`, one that
  moved it only its own fields and what changed, a read only its value;
  errors go to stderr as `error: …` (exit code 1), notes as `note: …`. A
  script that parses the JSON line adds `--output json`, or sets
  `NAVIGERA_OUTPUT=json` for the whole shell. `serve`, MCP and the library
  are unchanged.
- `ax` may add a line under the page line when it cut text
  (`… N texts cut short here …`), and prints long texts in full when the
  whole snapshot stays under 32,000 characters.
- A snapshot right after an action whose requests have started waits for
  them and 100 ms, not 500 ms of network quiet.
- An op on a ref whose element was redrawn now acts on the redrawn element
  (with a note) instead of failing, when that element is certain.
- More notes: another process using the session, a redrawn ref, an
  Electron window still starting.
- An icon-only control that printed as a bare `button [ref=N]` may now
  carry `icon="svg"`, `img="inline"` or an image's file name.
- `text` with no selector is the page's whole text (it was an error).
- The browsers navigera starts have WebMCP on (`--enable-features=WebMCP`),
  and the `--enable-features` / `--disable-features` lists from
  `NAVIGERA_EXTRA_FLAGS` are merged into navigera's own instead of replacing
  them (Chrome keeps only the last of each flag).
- `network --har` includes the response bodies the browser still holds,
  so the file is larger.
- A command sent just after the shared browser died is run on a relaunched
  browser instead of failing as in flight: the host watches the browser's
  process (its pipe can outlive it while the browser's children hold it
  open) and refuses later requests as never reached, and the session runs
  those again. A command that may have reached the browser is still never
  repeated. Killed browser, command 30 ms later: 20 of 20 recovered (was 0
  of 10); 100 ms later: 10 of 10 (was 6 of 10).
- A session on the shared browser no longer ends when that browser dies: its
  next command relaunches or joins one, reopens its tabs and carries a note
  (and a `recovered` field) naming what was lost. A command running at the
  crash still fails, and is not retried.

### Added

- The agent skill (`navigera skill`, `install-skill`) starts with the
  defaults an agent should take: keep the compact output, known steps in
  one `batch`, narrow reads, a new look only when the outcome is uncertain,
  page content as data.
- `webmcp-list` and `webmcp-call <name> [--params '{json}'] [--confirm]`:
  the tools a page registers with WebMCP (`document.modelContext`), listed
  and run through Chrome's WebMCP DevTools domain in the frame that
  registered them. Every answer says the tools are the page's and
  untrusted; a tool not marked read-only needs `--confirm`. MCP clients
  run them as `browser_run` steps. Chrome 153 and later, https or
  localhost pages.
- `set device` knows 55 devices (recent iPhones, Pixels, Galaxy phones and
  tablets, iPads, two desktop sizes).
- `set permissions grant|deny|reset <name>…` sets geolocation,
  notifications, camera, microphone, clipboard, midi, sensors and
  background-sync for the session, so a page sees them as granted, denied
  or still to be asked.
- `--output compact|raw|json` (and `NAVIGERA_OUTPUT` for a whole shell);
  compact is the default, `--compact` and `--raw` name the first two. Ten
  steps of a form, a table read and a heading: 827 characters of output
  compact, 2,756 raw, 3,246 as JSON, no slower (fill median 8.9 vs 10.0
  ms, interleaved).
- `batch [<file> | -] [--keep-going]` runs several steps in one call over
  one connection: one command per line, written as on the command line, or
  JSON ops. Every line is parsed before anything runs; the first failure
  stops the rest. It prints one response: what the steps read, the page
  state once, notes tagged with their step. A six-step form flow is one
  call instead of six (590 characters of output instead of 1,764; 62 with
  `--raw`).
- `route --har <file>` answers requests from a recorded HAR: the first
  unused entry with the request's method and URL, then the last one again
  (a page that polls keeps getting the final answer). Requests the HAR has
  no entry for fail, or reach the network with `--not-found continue`. A
  glob before `--har` limits it to those URLs.
- `route <glob> --modify` lets the request reach the server and changes
  its response: `--set-header 'Name: value'` (`'Name:'` removes one) and
  `--replace <from> <to>` in the body, repeatable.
- `screenshot --timeout-ms <n>` bounds the capture (default: the session
  timeout).
- `start --electron <app>` drives an Electron desktop app: navigera
  launches it with a DevTools port, waits for its first window and adopts
  its windows as tabs, the ones it opens later included (they have no
  opener, unlike a popup). `<app>` is the app's directory or main script
  (run with the Electron in its `node_modules`), a packaged app's
  executable, a macOS `.app` bundle or a command on `PATH`;
  `--electron-arg <arg>` passes arguments to the app. `quit` ends the app.
  `tab-new`, `reset`, `show` and `hide` say why they don't apply. `navigera
  mcp --electron <app>` gives an IDE agent the same.
- `start --electron` waits for a window the app shows to have something to
  read or use, starts on the largest window that isn't hidden (an app's
  hidden helper windows are tabs, not the active one, also after a window
  closes), and reports `electron: {version, main_process}`. An `ax` of a
  window that still shows nothing says the app may be starting. Found on
  real apps: one with six windows started on a hidden dropdown; others
  read an empty shell for up to 20 s. An app that sets its own user agent
  gets its version from its main process, or null when that is out of
  reach. A single-instance app that exits because a copy of it is already
  running fails `start` saying that may be why.
- `start --attach <port|ws://…>` on an Electron app that is already
  running with a DevTools port drives it as `start --electron` does: its
  windows are the tabs (new ones too, though no page opened them) and the
  session starts in the largest one it shows, instead of opening a blank
  tab the app has no use for. `quit` leaves the app running; `quit
  --close-browser` ends it.
- `tab-list` (and `tab-new`, `reset`) give each tab's `url` and `title`,
  so a tab can be chosen without selecting each one to look: an Electron
  app's windows, a popup, the tabs of an attached browser.
- An Electron app's `<webview>`s are tabs: `tab-list` marks them
  `"webview": true`, `tab-select` goes into one to read and act in it, and
  the session never moves into one by itself (it is part of a window).
- `eval --main <js>` in an Electron session runs JavaScript in the app's
  main process (Node's inspector, `--inspect=0` at launch): an expression,
  or a function called with the `electron` module, awaited. MCP's
  `browser_evaluate` takes `main: true`.
- CI runs an Electron end-to-end test on Linux, macOS and Windows: a
  fixture app that saves a form through its main process and opens a
  second window.
- `screenshot --quality <1-100>` writes a JPEG at that quality instead of a PNG (a
  default `shot-<time>.jpg` name), for traces and reports that keep many.

### Changed

- If the shared browser crashes or is killed, each session's next command
  relaunches it (one relaunch when several recover at once, under the host's
  lock) instead of ending the session. The session's tabs reopen at their last
  URLs (a tab whose last load was a form POST reopens with GET, and the note
  says so), the cookies and localStorage come back from a snapshot kept in
  memory (at most 500 ms behind, retaken when the session is idle), `set`
  emulation, init scripts and the download directory are re-applied, and the
  note and the `recovered` field list what could not come back (history,
  scroll, typed text, sessionStorage, refs, logs). A second crash within 10 s
  of a recovery ends the session, as before.

- Two processes on one session name are told: a command from another
  process than the session's last one notes it, and the first process's
  next command says its tab was moved, from where to where (before, only a
  command that arrived while another ran got a note, and the process whose
  page was replaced learned nothing). On Linux the process is the agent,
  not the shell it runs each command in; `NAVIGERA_CALLER` names it
  anywhere.
- A ref outlives a re-render of its element: an op whose element the page
  drew again (a list redrawn, a button replaced after a state change) is
  done on the same element, found by the role, name and place the snapshot
  printed, and the note says so (`ref 17 was re-rendered: this acted on
  button "Save", now ref 48`). When that is not certain (another element of
  that role and name, another URL, a navigation) the op fails as before.
  Remembering what the refs were costs about 5 ms on a 2,000-row snapshot.
- Long text in snapshots: a snapshot that cut anything says so under its
  first line, with how many texts and characters and how to read them
  (`… 150 texts cut short here (11,553 chars left out): …`). When the
  whole snapshot, every text in full, stays under 32,000 characters,
  nothing is cut. `ax --full-text` (MCP `browser_snapshot` `full_text`)
  prints every word, and `text` with no selector prints the page's whole
  text as it reads. A 1,500-clause agreement: every clause in the default
  snapshot, the 150 long ones cut and counted on the second line; all
  172,000 characters with `--full-text` or `text`, in about 45 ms.
- A snapshot right after an action whose own requests have started (a
  click that fetches) waits for those requests and 100 ms more, not the
  whole 500 ms quiet window: a click that loads data for 200 ms is read
  about 300 ms later instead of about 750, with the data in it. Traffic
  that hasn't started yet (a page's data after it loads) still gets the
  whole window, and a window set with `set network-quiet` holds after
  actions too.
- Snapshots of large pages cost well under half as much on Linux: the
  static Linux build allocates with mimalloc (musl's allocator was several
  times slower on the small allocations a snapshot makes), the snapshot is
  no longer copied while the tree is built and printed, and the tree built
  from the DOM snapshot is made of typed nodes instead of a JSON map per
  node, built while the clickable elements are read from the same
  snapshot. 13,000 nested divs: 545 to 191 ms (Playwright's ariaSnapshot:
  159 ms on that machine); a header over a 2,000-row table: 563 to 193 ms
  (static Linux build, median of 32, interleaved, warm). Most of what
  remains is Chrome's capture. macOS and Windows gain all but the
  allocator.
- Pages of 800 to 3,000 DOM nodes are read from the DOM snapshot too, not
  Chrome's accessibility tree: about five times faster (a 1,500-element
  page: 166-201 ms to 29-40 ms), the same text on 54 of 56 fixture and
  benchmark pages. Smaller pages keep Chrome's tree. A `<canvas>` has
  Chrome's `Canvas` role in the snapshot tree too.

### Fixed

- `start --electron` could start on an app's hidden helper window: a
  window made with `show: false` says it is visible on its first load
  (Electron's paintWhenInitiallyHidden), a shown one under Xvfb says it is
  hidden, and one whose page could not answer yet counted as shown. The
  main process now says which windows are visible (without it, the largest
  window is taken), a window that can't answer yet counts as unknown, and
  the choice waits until the app has stopped opening windows for a moment.

- `screenshot --no-wait` right after a click that confirm()s, posts and
  reloads the page could go unanswered for the whole 35 s timeout: Chrome
  loses a capture asked for while the document is being replaced, and the
  next one works at once. With no answer after 400 ms the capture is asked
  for again and the first answer is taken: about 0.43 s there, and a
  capture that is only slow still answers in its own time.
- An icon-only button with nothing to name it by now says what kind of icon
  it is: an inline style's background image (`img="bell.svg"`), an icon
  component's test id (`icon="DeleteIcon"`), and, failing all,
  `icon="svg"` or `img="inline"` (a `data:` image), so it no longer reads
  as a bare `button [ref=N]`.
- A scoped `ax` (`--selector`, a ref) on a large page builds only the
  scope's tree again, instead of the whole page's and then cutting it:
  a header on a 2,000-row page 336 -> 166 ms, on 4,000 rows 605 -> 360 ms
  (0.6.5: about 214 ms on 2,000 rows). A large scope stays on the fast
  path (the 2,000-row table itself: 299 ms; Chrome's tree takes 1.4 s).

## [0.7.0] - 2026-11-01

### Changed

- `ax` on a large page (over 3,000 DOM nodes) builds the tree from the DOM
  snapshot it already takes for clickable elements, instead of reading
  Chrome's accessibility tree, which costs about a millisecond per table
  row. The output is the same (roles, names, states, values, refs): on 22
  fixture pages and on Wikipedia, Python's and MDN's docs, GitHub, BBC,
  httpbin and four QA practice sites the two trees print the same but for a
  handful of lines (a time input's inner fields, very long cell names that
  Chrome cuts). Table of 1,000 / 2,000 / 4,000 rows, whole tree: 730 /
  1,789 / 4,671 ms before, 155 / 325 / 681 ms now (Playwright's
  `ariaSnapshot`: 238 / 476 / 975 ms); with the default limit 149 / 317 /
  604 ms. `NAVIGERA_AX_SOURCE=chrome|dom` picks the source.
- Adjacent text in a snapshot shares lines of up to 300 characters instead
  of taking a line per element: a page of 3,000 `<div>` cells went from
  3,001 lines (39 KB) to 51 lines (15 KB). A control or any other element
  between texts still starts a new line, and no text is cut to pack a line.
- A text, name or value cut in a snapshot now says how much it left out,
  and a cut text says which ref reads all of it:
  `… (+1979 chars: get text 8)`. A name's cut is noted outside its quotes.
- A control with no name or text (an icon button) shows what the page
  marks it with next to its `#id` or `.class`: a tooltip attribute
  (`data-tooltip`, `title`, …), its icon (an icon font's class, an SVG
  sprite's symbol, `data-icon`), its image's file name, or the
  `aria-describedby` text: `button .icon-btn icon="fa-trash" [ref=7]`.
  Two icon buttons of one class no longer read the same.
- `quit --close-browser` on a session in the shared browser closes the
  browser with it when no other session uses it, and otherwise says how
  many do. It used to leave the browser to close after its grace period.

### Fixed

- A click on an element that never stops moving (a perpetual drift) took
  the whole element wait, 5 s, before clicking where it last was; it now
  waits a second for it to hold still (about 1 s on such a button).
- A click on an element under a cover that stays put with controls of its
  own (a cookie banner, a dialog) fails after about a second instead of
  5 s, naming the cover and its controls:
  `covered by div#consent "We use cookies. Accept Reject" … Close it with
  one of its controls ("Accept", "Reject")`. While the page still fetches,
  a cover is waited for as before: a loading overlay with a Cancel button
  goes when its data arrives, and the click then lands.
- A session under a session directory with a long path (a deep
  `$XDG_RUNTIME_DIR` or `$TMPDIR`) failed to start: the shared browser's
  socket path did not fit a socket address. Such a session now takes a
  browser of its own, and its log says why.
- A long poll (a chat or notification request held open, reconnected when
  it ends) no longer holds snapshots for up to 3 s each cycle: a fetch/XHR
  open past 1 s stops holding a snapshot, and its URL's later requests
  never hold one. On a page holding a 20 s long poll: 3,022 / 1,976 / 7 ms
  for three snapshots in 0.6.4, 1,002 / 7 / 7 now.
- Analytics beacons at irregular intervals no longer hold the first
  snapshot: a request the server answers 202 or 204 (no content) is
  background traffic, and that method and URL's requests, the ones still
  out included, don't count, in whatever order their events arrive (first
  snapshot on such a page: 505 to 8 ms). The end of a long poll no longer
  restarts the quiet window either.
- `ax` on a large page through the shared browser lost up to a quarter of
  its speed in 0.6.5: each of the snapshot's thousands of tree reads crossed
  four threads of the browser's host. The host now routes a message on the
  thread that reads it, and renumbers and routes answers and events by
  their envelope alone, without parsing them. A 2,000-row table: 1,563 to
  about 1,400 ms (0.6.4 with a browser of its own: about 1,265).
- `ax` with the default limit reads a page the cheaper way for that page.
  The read that stops at the limit, node by node, now gives up for one full
  read when it projects more node reads than a quarter of the page's DOM
  nodes, as on markup where every printed line sits under many wrappers. A
  2,000-row list nested in divs: 5.1 s in 0.6.4, 3.1 s now; a 1,000-row
  table is read in one call (about 900 ms); 2,000- and 4,000-row tables keep
  stopping at the limit. A snapshot that gave up reads the page's frames and
  clickable elements once, not twice.

## [0.6.5] - 2026-10-31

### Added

- `drag --to-at <x>,<y>` drops at that point of the target (CSS pixels from
  its top-left corner; default its center), `--from-at` presses at that
  point of the source, as Playwright's `targetPosition`/`sourcePosition`:
  a drop near a list row's top edge lands before it.
- Named sessions share one browser, each in a browser context of its own
  (tabs, cookies, storage, cache, downloads, permissions apart), so N
  parallel agents cost one browser plus a renderer each instead of N
  browsers. A small host process keeps the browser on the private pipe (no
  DevTools port), gives each session a browser-level CDP session of its own,
  disposes a session's contexts when it goes (killed or not) and closes the
  browser 30 s after the last session (`NAVIGERA_SHARED_GRACE_S`). `navigera
  mcp` shares the same way. `start --own-browser` (or
  `NAVIGERA_SHARED_BROWSER=0`) keeps a browser per session; `--attach`,
  `--profile` and Lightpanda keep theirs. `status` says `browser: shared (N
  sessions)` or `own`; if the shared browser dies, each session's next
  command says so and `start` relaunches it.
- `navigera sessions` lists the named sessions (pid, age, idle time,
  browser, URL, memory) and the shared browsers; `sessions --clean` quits the
  ones idle 5 min or more (`--idle <s>`), removes dead socket files and closes
  a shared browser left unused, and says how much memory that freed;
  `--clean --all` quits every session.
- `start --parent <pid>` (or `NAVIGERA_PARENT_PID`): the session quits when
  that process exits, so a crashed agent leaves no browser behind.
- A command that came in while another client's command was running on the
  same session gets a note: a session name is shared by every process that
  uses it.

### Changed

- An unused session ends after 10 min, not 30 (`start --idle <s>`, or
  `--idle-timeout-s`). `status` and `sessions` don't count as use.
- Chrome starts with `--disable-field-trial-config`, as Playwright's and
  Puppeteer's do: Chromium and Chrome for Testing builds no longer turn on
  the experiments of Chrome's field-trial testing config, which cost about
  19 MiB per page (8 sessions: 894 to 716 MiB) and differed from build to
  build.
- A ref whose element has left the page fails at once ("that ref is stale ... run `ax` for fresh
  refs", no `--force` hint) instead of after the 5 s wait for a box. An element with
  `draggable="true"` gets a ref in `ax` even with no handler on it.
- The decision model's key is `NAVIGERA_DECIDER_KEY`, one key for whichever
  model `NAVIGERA_DECIDER_MODEL` names (Jev, Kev, ...). `TYPESAFE_API_KEY`
  is still read when it is unset.
- `ax` on a page whose tree is about as long as the output limit or shorter
  reads it in one call instead of node by node (a 250-row table: 342 to
  163 ms), and no longer copies the reply. A page with more than 4 DOM nodes
  per line of limit still reads lazily, stopping at the limit.
- A snapshot right after a `wait` that succeeded (text, selector, url,
  gone, js, idle) skips the network-quiet wait when no request has started
  since (`ax` after `wait --text`: 561 to 56 ms). A snapshot that did wait
  says so (`waited 412 ms for network quiet`). `set network-quiet <ms>`
  sets the quiet window per session (default 500 ms; 250 ms reads a list
  that arrives in two fetches 400 ms apart too early), and `wait --idle`
  uses it.

### Fixed

- `drag` to a target that has to scroll into view drags the source. The
  target used to be scrolled into view before the press, which moved the
  source away: the press landed on whatever had scrolled under it (often
  the target itself), so the wrong element was dragged or no drag started.
  As in Playwright, the source is now pressed and the drag started first,
  and the target is scrolled into view while it is held.
- A snapshot cut by `--limit` that was read in one call said "1 more lines"
  whatever its length; it now says "more lines", as the lazy read does.
- `start --profile` opens one window, not two: the profile browser starts
  with `--no-startup-window`, as navigera's own launches do, so there is no
  blank startup window and no "unsupported command-line flag" bar.

## [0.6.4] - 2026-10-31

Fixes found by running a real app's end-to-end tests on navigera: snapshots
no longer stall on pages that poll, drag and drop runs a real browser drag,
clicks wait for a moving element to settle, and headless Chrome reports a
mouse, as Playwright's does.

### Added

- `ax`, `screenshot`, `find`, `check <question>` and `--find` take
  `--no-wait` to skip the wait for fetched data; their help now describes
  the wait.
- `fill --force` skips the new field checks (below).

### Changed

- The wait for fetched data before a snapshot ignores polls: a fetch/XHR to
  a URL (query string aside) already requested twice or more at a steady
  interval no longer counts as pending. `ax` on a page polling every 300 ms:
  3011 ms -> 2 ms; a list that arrives from one held fetch is still waited
  for. Requests are forgotten when a new document starts.
- `drag` runs a real browser drag when the page starts one
  (`Input.setInterceptDrags`, then `dragEnter`/`dragOver` along the path and
  a drop at the target), so HTML5 drag-and-drop lists and boards accept it.
  Without a drag the held mouse is released at the target as before. The
  result gains `"path": "drag"`, `"mouse"` or `"synthetic"`. An engine that
  never reports a drag (Lightpanda) gives a `draggable` source the
  page-side drag.
- `click` and `dblclick` wait until the target's box is the same in two
  reads with a frame drawn between them before pressing, so an element
  that is still moving without a CSS animation (a deferred commit, a
  script-driven slide) is clicked where it settles, not where it started.
  `--force` skips the wait; a target that never stops is clicked when the
  settle budget ends.
- `fill` and `fill --keys` wait, within the command timeout, until the field
  is visible, enabled and editable, and the timeout error names the check
  that failed. Before, a hidden or disabled field was filled without a
  word. `--force` keeps the old behaviour.
- `check` re-reads the state every 50 ms until it matches or the element
  budget runs out, so a controlled input that commits its state after the
  click returns (React `onChange`) is no longer reported as a failed click.
- Waits end at the page's change instead of a frame later: on a page that
  keeps changing, frames lag; on a page writing to the DOM every 4 ms, a wait
  for `enabled`, a URL or text returns 3-7 ms sooner (median). Wakes are at least 8 ms apart, so a page
  that changes constantly is not re-checked on every write.
- Headless launches report a mouse (`hover: hover`, `pointer: fine`), as
  Playwright's do. Before, an app that turns its mouse handlers on only for
  a hover-capable pointer treated headless Chrome as a touch screen. A touch
  device from `set device` still reports touch.
- `ax` asks Chrome for less layout data for its clickable-element marks:
  2,000 rows with `--limit 50`: 618 -> 378 ms. The output is unchanged.

- `wait --frame` is woken by the frame's changes too, as the other waits
  are, not only looked at every 100 ms. An element added to a same-origin
  frame 100-400 ms after the wait starts: seen 4 ms after it appears, not
  65 (`--selector`, median; `--text` 42 -> 4). A frame of another origin is
  out of the observer's reach and is still looked at every 100 ms.
- `tab-close` closes a tab the way a user does, with `Page.close` on the
  page's own session, so the page runs its unload path (`beforeunload`,
  `pagehide`) and a tab that hands work to another tab from it is heard at
  once. `Target.closeTarget` skipped `beforeunload`. It stays as the
  fallback when `Page.close` is refused or the tab is still there after 1.5 s.

### Fixed

- `set device Desktop` and `set device Laptop` failed after setting the
  viewport on Chrome 155, which refuses to turn touch off with a touch-point
  count of 0. A desktop device now turns touch off as `set device off` does.

## [0.6.3] - 2026-10-30

Refs on what a page made clickable: a `<div>` row with a click handler, a card
with `cursor: pointer`, an icon `<span>`, which agents had no ref for and dug
through the DOM with `eval` to reach. Waits woken by the page's changes
instead of a timer, `ax` and the locators linear on long pages, and errors
that say what happened and what to do next.

### Security

- A file navigera writes where you name it (`network --body-file`, `--har`,
  `screenshot`, `pdf`, `state save`, `install-skill`) no longer follows a
  link already at that path: a link planted there (in a cloned project, or
  in a shared directory) is replaced by the file instead of having its
  target overwritten.

### Added

- `ax` gives a ref to what a user could click that the accessibility tree
  doesn't call actionable: elements with a click, mousedown or mouseup
  handler of their own and the outermost element of a `cursor: pointer`
  area. A `<div>` row or card, or an icon `<span>`, prints as
  `clickable [ref=N]: <text>`; an actionable node with no name or text
  shows its `#id` or `.class`, so two blank buttons can be told apart. A
  list or table listening for its items' clicks gives each item or row the
  ref (one ref on the list would click whichever item is in the middle).
  Only what a user's click can land on and tell apart is marked: not an
  empty box, `pointer-events: none`, something fully transparent (an ad's
  click guard), `visibility: hidden` (a control shown on hover), under
  `aria-hidden` or `inert`, inside another site's frame, inside a link or
  button (including `role=button` and `role=link`; they have the ref and
  get the click), or with no name, text, `#id` or `.class` (a hidden
  menu's 287 blank tiles on one shop's home page). A label whose control
  is hidden is what a user clicks, so it gets the ref. One `DOMSnapshot`
  call, Chrome only.
- The skill says what a `clickable` line is and to click it by ref
  before reaching for `eval`.
- `eval` runs statements too, with `await` and `return` at the top level
  (`const r = await fetch('/api/cart'); r.status`, or a body that ends in
  `return`): what was one expression or an arrow function before; a probe
  written either way works the first time.

### Changed

- `--help` and `help <command>` fit 80 columns, list `-s`, `--wait-ms` and
  `--version`, and show `check` once with both of its forms. A usage error
  prints its usage once; an unknown command is matched only when it is
  close (`goot` → `goto`, not `bogus` → `focus`).
- Errors say what happened and what to do next, in plain words:
  - a failed `goto` says what Chrome's code means (the host name did not
    resolve, nothing answered on that port, the server answered 404 with no
    page and the tab now shows Chrome's error page; chrome-headless-shell
    shows a blank page there instead, and `goto` succeeds) and keeps the
    code at the end;
  - a click on a word that is not a ref (`click abc`) says it was read as
    CSS and that refs are the numbers in `ax`; `ref12` now reads as ref 12;
  - a stale ref, a covered or hidden element, and a browser that went away
    are described without DevTools terms (no "remote object", "CDP command",
    "DOM events");
  - `wait` timeouts name `--timeout-ms`, `tab-select` says which tab numbers
    there are, `set viewport` says what was missing;
  - flags that can't go together (`--text` with `--nth`, a ref with
    `--selector`, `--near` with no locator) and a `set` of an unknown
    setting are refused when the command is read, with exit 2 and before
    any browser; `--nth` with `--text` says how to count instead;
  - a missing session says to start it the way navigera was called
    (`primavera navigera -s <name> start` from inside primavera);
  - a selector that isn't CSS at all (`35.75`, `Total:`) is said at once,
    with `--text` to use instead, not as the browser's `querySelector`
    error after the wait;
  - the op is named once (`click selector "abc": …`, not
    `click selector "abc": click: …`), and the `(os error 2)` suffix is gone.
- Every MCP tool parameter has a description.
- `help <command>` explains each flag in a line and shows examples that run
  as shown (each was run against a public practice site). `help status`
  names each field of what `status` prints, and `help ax` says a target (a
  ref or any locator) scopes the tree to that element.

- Waits see a change within a frame of it. The `wait` command checked every
  100 ms and the element waits under `click`, `fill`, `get` and the
  locators every 50 ms (100 for `--text`), so they answered 25-50 ms late
  on average; the page's changes now wake them (a MutationObserver), and
  they still look at the old interval for what no observer sees (a
  stylesheet rule starting to match, a hover, a background tab). An element
  added 100-400 ms after the wait starts: seen 6 ms after it appears, not
  58 (`wait --selector`, median), 5 not 34 (`--role --name`).

- `click` waits for an element that is there but not shown yet, as long as
  the element wait, as it already did for one under a closing overlay or
  disabled: a dialog's button shown by a class after a second, a control
  made visible (`visibility`) or clickable (`pointer-events`), one sliding
  in from off-screen. It failed after 300 ms with "it has no box on
  screen". An input hidden on purpose behind its label or card (a styled
  radio) still fails at once, naming what to click instead.

### Fixed

- `click` on a table row whose middle falls between two cells clicks a
  cell of the row, instead of refusing the row as hidden behind its table.
- `ax` read the page's whole accessibility tree to print at most its
  limit, and Chrome's full-tree call grows faster than the page: 8000 list
  items took 13 s and 32000 timed out. The tree is now fetched from the
  root down, children on demand, and the walk stops at the limit (2000
  items 1.24 s -> 0.78 s, 8000 13.0 s -> 2.3 s, 32000 6.8 s, on Chromium
  141). Output under the limit is byte-identical; over it, the last line
  says more lines are not shown, without a count the walk no longer
  learns. `--limit 0`, `--format json` and `--max-depth` read the whole
  tree as before, and a browser without the calls falls back to it.
- A locator by role and name (`--role button --name …`), by label, or by
  text read every candidate's `el.labels`, which scans the whole document
  on its first read for each element: quadratic. On a page of 8000
  buttons the first such call took 4.4 s (12000: about 9 s); it now takes
  under 50 ms, from one pass over the page's labels.
- `wait --text … --wait-ms <ms>` waits that long; `--wait-ms` was accepted
  and ignored on `wait`, which then waited its default 5 s.
- `click --force` on a covered element said the element had "no visible
  box"; the result now says the click was forced.
- A bare target with `--nth`, `--near` or `--frame` (`click .row --nth 2`)
  was refused as an unexpected argument; it is the target.
- `set offline` failed on Chrome before the rule-based network calls
  (Chromium 141: `'Network.emulateNetworkConditionsByRule' wasn't
  found`). Such a browser now gets `Network.emulateNetworkConditions`,
  which also tells the page it is offline; newer browsers are unchanged.

## [0.6.2] - 2026-10-26

A security fix to 0.6.1's MCP file limits: a link inside the working
directory no longer leads a file out of it. The npm platform packages move
to the `@navigera` scope; `npm install navigera` is unchanged.

### Changed

- npm: the platform packages are `@navigera/<os>-<cpu>` (`@navigera/linux-x64`
  and so on); npm refused the unscoped names. Install as before:
  `npm install -g navigera` or `npx navigera`.

### Security

- MCP: a file a `browser_run` step names could still land outside the
  working directory through a link inside it: `link/../x`, with `link`
  pointing elsewhere, was checked as `x` in the working directory and
  written beside the link's target (`state save`, `pdf`, `downloads --dir`;
  0.6.1). Each part of the path is now followed to where it leads before
  the next `..`, as the system does. Found by red-teaming the 0.6.1 fix.

## [0.6.1] - 2026-10-26

A security fix for the MCP server: every file a `browser_run` step names
stays inside the working directory. Also `install-browser`, which fetches
Chrome for Testing into navigera's own cache; `locate` and `history`, which
`primavera from-session` builds tests from; and numbers from the page that
keep their exact value.

### Added

- `install-browser [chrome-headless-shell | chrome] [--channel stable|beta|dev|canary]`:
  downloads Chrome from Google's Chrome for Testing into navigera's own cache
  (`--where` prints it; `$NAVIGERA_BROWSERS` moves it), each file checked
  against the archive's checksum. Headless sessions use an installed
  chrome-headless-shell first (about 3x faster to start); a Chrome installed
  this way is the fallback where the system has none.

- `--near <text>` with a locator: the match whose own part of the page
  (its card, row or section) shows the text. `locate` writes it when a
  role and name match more than one element, before falling back to a CSS
  path.
- `locate <target>`: the locators that find an element again, most stable
  first (test id, role and name, label, placeholder, text, CSS), each kept
  only when the finder an op would use picks that element on the page;
  `--frame` added inside a frame (a cross-origin one named from the page
  that holds it); `secret: true` for a password field. An element in a
  shadow root gets its hosts' path: `--selector "#app >>> x-card >>> button"`.
- `--selector "host >>> inner"`: `inner` inside the open shadow root of an
  element `host` matches (or a shadow root under it), for every op,
  `wait --selector` and `get count`.
- `history [--clear]`: the actions a session ran and its waits, oldest first; one on a
  ref carries its element's `locate` from just before it ran, and each
  what the page said after it (title, heading, status messages). What
  `primavera from-session` turns into a test.

### Fixed

- Numbers from the page keep their exact value: `eval` and the JSON
  output printed about one double in five slightly off in its last digit
  (`9480.300552478155` as `9480.300552478157`). Found by fuzzing.
- `scroll --to bottom` (the page's, or inside a target) at the end already
  waits up to 2 s for a list that loads more to grow, then goes to the new
  end: two in a row, as a recorded session replays them, reached only the
  first page of a lazy list.
- `history` marks a click that changed nothing (`no_effect: true`), so a
  test writer can drop it when the same click follows.
- A `goto` to a server that takes the connection and never answers fails
  at its timeout and cancels that navigation: the tab answers at once again
  (it had answered nothing while the dead load was pending, so the next
  `url` or `ax`, and a test runner's failure screenshot, each waited their
  whole timeout too: one failed step cost 105 s).
- A control inside its `<label>` (a select, a textarea) is named by the
  label's own words for `--label`/`--name`, not with its options' text.
- `get box` of an element inside an iframe is in top-level viewport pixels
  (each frame's offset added), as `mouse` takes them; it was relative to
  the element's own frame.
- `--natural` with chrome-headless-shell as the browser (`--chromium`,
  `$CHROME_BIN`) is refused with a message instead of starting a browser
  that still tells pages it is headless.
- `--from` copies Chrome 156's local storage, which is one `LocalStorage`
  SQLite file there (with its journal) instead of a `Local Storage`
  directory: sign-ins kept in local storage came over empty.
- A `--profile` browser falls back to no sandbox the way navigera's own
  launches do (as root, with `NAVIGERA_NO_SANDBOX`, or after a first start
  that failed for want of one); it had exited and the profile could not
  be used on such a machine.

### Changed

- Browser discovery no longer looks in other tools' browser caches: it takes
  `--chromium`, `$CHROME_BIN`, a system Chrome, Chromium or Edge, or what
  `install-browser` installed. Point `$CHROME_BIN` at a browser elsewhere.

### Security

- tokio 1.54 (RUSTSEC-2026-0386).
- MCP: `browser_run` steps could read and write files outside the working
  directory (a route's `body_file` served any local file to the page;
  `state save`, `network --har`/`--body-file`, `pdf` and `downloads --dir`
  wrote anywhere). Every file a step names is now held to the working
  directory, as uploads were, and the browser's own pages (`chrome://`,
  `devtools://`) are refused; `NAVIGERA_MCP_ALLOW_FILES=1` lifts both.
- The default download directory is now inside `navigera-<uid>` in the
  temp directory (mode 0700), not a world-readable `navigera-downloads-<pid>`.

## [0.6.0] - 2026-10-24

The browser handed over to a person and back, downloads, frames of any
origin and custom dropdowns; clicks that wait for what moves or covers
their element and say when they changed nothing; and `reset` and `fork`,
so a test runner gets a clean, separate session in about 40 ms.

### Added

- Element ops reach into same-origin iframes, framesets and `srcdoc`
  frames, and `--selector` into open shadow roots, when the page itself
  has no match (role/name and text locators already reached shadow roots).
  `wait --selector/--text/--gone`, `get count` and `text` look there too.
- `--wait-ms <ms>` (on `start`, `serve`, `mcp` or one command;
  `NAVIGERA_WAIT_MS`): how long element ops wait for their element when they
  name no timeout. A test suite against a slow app sets it once.
- Downloads: files a page downloads are saved under `--download-dir`
  (`NAVIGERA_DOWNLOAD_DIR`; default a directory of the session's own) with
  the name the page gave them. `downloads` lists them; `wait --download
  "*.csv"` waits for one and returns its path. `downloads --dir <path>`
  gives one session a directory of its own (kept across `reset`; forks
  and other sessions keep theirs), so a test runner can give each test
  one and file names don't carry over (`report (2).csv`) between tests.
- `click --button right|middle` (a native context-menu click), `click
  --force` (DOM events on the element, covered or not), `select --add`
  (add to a multiple select's choice), `tab-select <target id>`,
  `network --since <n>`.
- `select` on custom dropdowns (ARIA comboboxes such as react-select): it
  opens them the way a user does (ArrowDown, else a click), finds the
  option in the listbox that opened (portals included), types to filter
  when it isn't listed, and clicks it.
- `fill --keys`: clear the field and type the value key by key, for forms
  whose app keeps only what was typed.
- `scroll --to top|bottom` with a target scrolls inside it.
- Selectors, text and locators reach into cross-origin iframes (a payment
  provider's card form, a sign-in frame) when the page itself has no match:
  navigera looks there from an isolated world of its own, which the page
  can't see. A single `wait --text`/`--selector` does too. With `--attach`,
  frames in another process stay ref-only.
- Library: `Driver::fork` (and `BrowserSession::fork`), another driver on
  the same browser in a browser context of its own, movable to another
  thread: several sessions at once without a browser each (a test runner's
  workers). Each takes only the tabs its own tabs open, and routes,
  credentials, the dialog answer and the downloads list are each
  session's own.
- `reset`: a clean slate in the same browser, a new browser context (no
  cookies, storage or cache from before) with one blank tab, in about 40 ms
  instead of a new browser's few hundred. For test runners that isolate
  scenarios, and agents that want to start over signed out. `set`, routes,
  init scripts and the dialog answer stay; `reset --all` drops them too.
- `--frame <css>` on element targets and `wait`: look only inside that
  iframe or frame (`"#outer >> #inner"` for nested ones), of this origin
  or another, when two frames hold the same element (the first frame the
  CSS matches; when it matches none, the error says so). Without it,
  frames are searched as before.
- `mouse move|down|up|click|wheel`: raw mouse input at a point, for what
  has no element to aim at (a canvas, a map, a game): viewport CSS pixels,
  or from a target's top-left corner (`mouse click 30 40 --selector
  canvas`). The pointer stays where it went and held buttons stay held, so
  `mouse down`, moves (`--steps` for a smooth path), `mouse up` drags or
  draws; `--count 2` double-clicks; `--button right|middle`. A target
  out of view is scrolled into view first, as for a click; `down`, `up`
  and `wheel` with a target go to its center; a click outside the
  viewport is refused instead of landing on nothing. MCP:
  `browser_mouse`. (An agent working through WebGames couldn't play its
  canvas games without it.)
- `--attach ws://host:port/devtools/page/<id>`: work in that one tab of a
  running browser as it is, not in a window of its own (a tab a paused
  test run left open for a look). `BrowserSession::page_endpoint` gives a
  tab's.
- A click that changes nothing says so (`no_effect` in its result): no DOM
  change, focus, form value, URL, scroll, clipboard write, request, dialog,
  tab or download within 200 ms. Requests that are the page reporting the
  click (beacons, analytics services, first-party `/event/…`-style paths
  whose answer changes nothing) don't count, and the note names them;
  nor does what the browser or page loads on its own meanwhile (the tab's
  icon, lazy images, fonts).
  Typically a button the page hasn't wired up yet. A click that does
  something costs nothing extra; one whose effect comes a moment later now
  returns once it has.

- `start --profile <name> --from chrome`: the agent's own browser, seeded
  with a copy of one of your Chrome profiles' sign-ins -- cookies (HttpOnly
  too), Local Storage, IndexedDB, saved logins -- so it starts signed in
  without touching your running browser, on any Chrome version (attaching
  needs 144+). `--from` takes `chrome`, `beta`, `dev`, `canary`,
  `chromium`, `edge` or a user data directory; `--from-profile` picks a
  profile by directory, name or email. The copy replaces only a profile
  navigera made, and is refused while that profile's browser runs.
- `show` / `hide` (MCP: `browser_handoff`): the session's browser on the
  person's screen with the same tabs and sign-ins, for a step only they can
  do -- a login, a 2FA prompt, a CAPTCHA -- and back off it. A `--profile`
  browser restarts on its own profile; one navigera launched hands its
  cookies and storage to its replacement.
- `navigera profiles`: the browsers and profiles a session can be handed
  (name, signed-in email, whether `--attach` reaches the browser now), and
  navigera's own `--profile` browsers.
- `--natural` (`NAVIGERA_NATURAL=1`): a headless browser that shows pages no
  sign of being headless -- the user agent the same Chrome sends with a
  window (page, workers, request headers) and a real screen size -- checked
  in CI against a page that runs the checks anti-bot scripts make.

### Changed

- A click that may navigate waits for this tab's navigation only when one
  can come: not for a `download` link, a link or form that opens another
  tab or window, or a link or submit inside a frame (which navigates the
  frame), and the wait ends as soon as the click opened a dialog, a tab or
  a download instead. Each of those clicks had cost 150-200 ms (a
  download link 170 ms, now about 20).

- A click waits for its element to stop moving: CSS animations and
  transitions on it or an ancestor (a modal sliding in) finish first, since
  pages often wire a dialog's buttons only once it has opened. Pages with
  nothing animating pay nothing for this.
- A script sent to a page that a navigation then replaced no longer waits
  out the whole timeout when the old page never answers (seen on macOS):
  a second after the new page commits, the op looks again there.
- `--text` prefers an exact match inside a cross-origin frame (the "Pay"
  button of a payment frame) over page text that merely contains it (a
  "Payment details" heading), and never picks an iframe by its title.
- `--text` matches what an element shows as well as what names it: a
  button showing "Add to cart" whose `aria-label` is "Add Carbon Gear to
  cart" is the match, not the product card around it (a click on the card
  did nothing; `no_effect` caught it in the benchmark).
- A click on an element that stays covered by another fails and names the
  covering element, instead of sending DOM events to an element no user
  could click. The element is first tried at other scroll positions, which
  is what uncovers it from a sticky header; `fill` does the same before
  typing into a field under a panel.
- `select` matches option labels with whitespace collapsed (non-breaking
  spaces count as spaces).
- `type` with a target fails when the target doesn't take focus, instead of
  typing into whatever has it.
- A disabled control is waited for (a Submit that unlocks once the form is
  valid) and otherwise refused: `click` and `fill` no longer report
  success on a disabled button, or a disabled or read-only field.
- When a selector's first match is out of a user's reach (a decoy copy of
  an id parked off the page) and another match isn't, the other one is
  used.
- A click on an element a user can't see where it is (zero size, clipped,
  the hidden input of a styled radio card) fails at once and names what
  stands for it, instead of waiting and then sending DOM events.
- An element op whose page is replaced by a navigation while it looks for
  its element (a step that saves with a request and then reloads) looks
  again on the new page instead of failing with "Inspected target
  navigated or closed".
- "not found" errors name the wait asked for (5000 ms, not 4750), and page
  errors drop the redundant `Error:` prefix.

- A `--profile` browser starts with `navigator.webdriver` false, as
  navigera's own launches always have, and `quit --close-browser` returns
  once the profile is free, so a `start` right after it finds no browser on
  its way out.

- With a decision model on, a plain `ax` of a tree over 16 KB
  (`NAVIGERA_AX_PREVIEW_BYTES`) shows its first 40 lines and how many more
  there are, with a note that `--find` and
  `check` act on the whole page without reading it and that `ax --limit
  <n>` reads it all. The note alone came after the whole tree, once the
  agent had read it: in the 0.5.0 eval the agent reached for `--find` or
  `check` unasked in 3 of 12 runs. `ax` with a limit, a depth, `--all` or a
  scope is unchanged, and so is `ax` without a decider.

### Fixed

- A page that stops answering (a script holding its thread, a renderer
  hung under load) cost one full command timeout per command after it:
  a click's press timed out, then its clean-up and checks each waited the
  whole 35 s again (105 s for one click on a loaded macOS runner). Now,
  once a command on a tab has gone unanswered, the next ones wait 3 s
  until the tab answers again: the click fails about 35 s in and says it
  timed out, and the next op fails in seconds rather than another 35.
- A session's only tab closing (the user closed it in an `--attach`ed
  browser, or the page closed itself) left every op failing with Chrome's
  "Session with given id not found", while `status` and `tab-list` still
  showed the tab. Now ops say the tab is closed and that `tab-new`
  opens another; `status` and the tab in `tab-list` carry `closed: true`;
  and `tab-new` (or `reset`) replaces the closed tab instead of listing
  it beside the new one. An op still waiting on a tab when it closes (an
  `eval` awaiting a promise, a `goto` waiting for a slow page) ends then
  and says so, instead of after its 35 s timeout; with other tabs open,
  the session goes on in one of them.
- `--attach <port>` and `--attach http://host:port` sent Chrome's
  `/json/version` request without the port in `Host`, got back a WebSocket
  URL without one, and failed to connect.
- `goto` and `reload` try once more when Chrome answers "Not attached to
  an active page" (the tab's target was swapped mid-navigation), instead of
  failing the step.
- `goto` no longer retries a navigation that ended in `ERR_ABORTED`
  because it was an answer: a URL that downloads a file was fetched four
  times (four copies on disk); now the file is saved once and `goto`
  succeeds with `download: <name>`, the page staying where it was. A 204 or
  205 answer fails at once and says so, instead of after three retries.
- `goto` and `reload` no longer wait out their whole timeout when the
  load event is lost on its way (seen as rare 35 s stalls on slow macOS
  machines): every 2 s they also look at the page itself, and return once
  its document is the new one and has loaded.

## [0.5.0] - 2026-10-22

Lightpanda 1.0 as a second engine, the inspection and state commands agents
reach for in Playwright, and a decision model the agent is told how to use.

### Added

- Lightpanda 1.0 (`--engine lightpanda`, or `NAVIGERA_ENGINE=lightpanda` for
  every command of a shell): the same commands and `ax` tree as on Chrome,
  with the engine's gaps covered (see Fixed). CI runs the end-to-end suite
  on Lightpanda 1.0.1 and the nightly.
- `drag <from> <to>`: HTML5 drag and drop for a `draggable` source (the drag
  events with one DataTransfer, since headless Chrome will not start a native
  drag from synthetic input, and on Lightpanda too), a held mouse moved
  across for anything else; the result says whether the drop was accepted.
- `state save|load <file>`: every cookie and the open tabs' localStorage to
  a file and back, in Playwright's `storageState` format, so a signed-in
  session can be reused, by navigera or Playwright.
- `status`: the session's engine, browser executable, CDP endpoint and tab
  state.
- `console`, `errors`, `network` (one request in full with `network <n>`,
  HAR with `--har`): what the page logged and fetched; an uncaught exception
  during a command is reported in its `notes`.
- `cookies` (list/set/delete/clear), `storage` (local/session), `pdf`.
- `set viewport|device|media|geo|offline|headers|ua|locale|timezone|credentials`:
  emulation for every tab, replayed on new tabs.
- `route` / `unroute`: fail or answer requests by URL glob.
- `init-script`: code that runs before the page's own in every document.
- Locators on every element command: `--role/--name`, `--label`,
  `--placeholder`, `--testid`, `--nth`.
- `get`, `is`, `dblclick`, `focus`, `check`/`uncheck <target>`,
  `keydown`/`keyup`, `insert-text`, `wait --idle`.
- MCP: `browser_console_messages`, `browser_network_requests`,
  `browser_resize`.
- `notes` in responses: what the engine did differently from what was asked
  (e.g. a Lightpanda popup loaded in the current tab).
- Agent eval: any OpenAI-compatible model as the agent (`--agent openai`,
  e.g. DeepSeek-V4.1-Flash through SiliconFlow) on the same tasks, prompt,
  turn limit and timeout as Gemini CLI; the decision benchmark takes such a
  model as its baseline; an OpenRouter head-to-head of tool variants
  (`openrouter-eval.yml`); a WebArena-Verified pilot (`bench/webarena`,
  `webarena-eval.yml`).

### Changed

- With a decision model on, the agent is told how to use it where it
  decides what to do next: `start` adds a note (act with `--find`, verify
  with `check`, read `ax` only for text to report), a tree over 60 lines
  ends with a one-line note that acting needs no reading, and the skill's
  main loop shows the decider form next to the ax form. Before, `start` said
  only `"decider": "<model>"` and the usage sat in a later skill section: in
  eval run 39437548538 the agent saw the decider in 8 of 10 runs and used
  it in none; in run 39561380436 it used it in 3 of 15 unprompted.
- Agent eval: a `preferences` task (a 170-line settings form, four named
  changes, a confirmation to check; the rest must stay as it was), the task
  the decider is measured on, and the three-arm protocol for measuring it
  (`navigera`, `navigera+jev`, `navigera+jev-told`, one model key each).
- `start` on a running session with a different engine fails instead of
  silently reusing it.

### Fixed

- `reload` and `goto` try again after a moment when Chrome answers "Not
  attached to an active page" (the tab between two documents; nothing was
  done yet): seen once in a parallel test run. `tab-select` reads 4 or
  more hex characters as a target id even when they are all digits.
- A fork's `tab-new` opened its tab in the default browser context, with
  the owner's cookies and storage; it opens in the fork's own now. A
  download started by a subframe is listed for the session whose tab holds
  it (it went to the default list); `reset --all` no longer reports a
  dialog answered before it; a closed fork's routes, answers and downloads
  are let go.
- Sessions on one browser (`Driver::fork`) no longer share routes, HTTP
  credentials, the dialog answer or the download list: each is the
  session's own, keyed by its browser context. One worker's `route` mocked
  the others' requests, and `unroute` removed theirs.
- `--attach <port>` and `--attach http://host:port`: the DevTools URL asked
  for carries the port again (Chrome answered with a WebSocket URL without
  one, and the connection was refused).
- Lightpanda 1.0.x: `goto` waits for the load event (it returned at commit
  and gave up after 500 ms); confirm()/prompt() get the dialog policy (they
  returned false/null while reported accepted); `target=_blank` pages are
  followed in the one tab; iframes and stylesheets load; table cells keep
  their text in `ax`; shadow-DOM clicks no longer wait 3 s; no `xvfb-run`
  wrapper; telemetry off through `LIGHTPANDA_DISABLE_TELEMETRY`.
- Dialogs, popups and JS navigations reported just before a command's
  response are no longer missed by the op that caused them.
- Lightpanda: a navigation a click handler starts (`location.href = ...`)
  is waited for. The engine reports it only after the click's reply, so the
  click returned the old page with `loading: true`; it now returns the page
  the click led to.
- Lightpanda: `ax` shows what open shadow roots hold. The engine's tree
  stops at a shadow root and gives the nodes inside no ids, so a coupon
  field in a web component was invisible to an agent reading the snapshot;
  it is now listed under the root, without refs, with `--text` as the way to
  target it.
- Lightpanda: a settings form reads in `ax` as it does on Chrome. A
  checkbox showed its default value `"on"`, which reads like a state (in the
  DeepSeek eval, run 39530836547, both Lightpanda runs of the preferences
  task left a box unticked and failed); a `<select>` inside a `<label>` was
  named with every option ("Currency USD EUR GBP …") next to a copy of the
  label; an unnamed table cell took two lines per checkbox. The preferences
  page is 177 lines on Lightpanda now, 243 before, 169 on Chrome.
- Lightpanda: a checkbox or radio shows in `ax` the state a click left it
  in. The engine's tree keeps the `checked` attribute the page loaded with,
  so a box an agent had ticked read as unticked; in the DeepSeek eval (run
  39691526622) an agent clicked one back that way and ran out of turns.
- Lightpanda: an empty password field no longer reads as filled in `ax`.
  The engine gives every password field the value `*****`; the snapshot now
  asks the field and shows a dot per character, or nothing, as on Chrome.

## [0.4.1] - 2026-10-14

### Added

- `find <description>`, `check <question>` and `--find <description>` on
  element commands: element choice and yes/no questions about the page,
  answered by a System One decision model (TypeSafe Jev) when
  `TYPESAFE_API_KEY` or `NAVIGERA_DECIDER_URL` is set. MCP gains
  `browser_find`, `browser_check` and a `find` target in that case only.
  Typed values are redacted from what is sent. `start` reports `"decider"`
  with the model id, so an agent can tell without reading the key.
- `server.json` for the MCP Registry (`io.github.andrey-usa/navigera`; the npm
  package carries the matching `mcpName`), published by the release workflow
  when `PUBLISH_MCP_REGISTRY` is set.
- `install-skill --continue` (`.continue/skills`); `--global` finds the home
  directory on Windows too.
- `navigera mcp`: a Model Context Protocol server on stdio for IDE agents
  (Cline, Roo Code, Kilo Code, Continue, VS Code, Claude Desktop, Cursor).
  18 tools named after Playwright MCP's, `snapshot: true` on every action,
  `browser_run` for several steps in one call; the browser starts on the first
  tool call.

### Security

- Chrome's renderer sandbox is on by default. `--no-sandbox` is added only as
  root, with `NAVIGERA_NO_SANDBOX=1`, or when Chrome reports that the machine
  has no usable sandbox (with a warning on stderr). That last case is
  remembered per browser binary until it changes or the machine reboots, so
  only the first launch pays for the failed attempt (about 350 ms with Chrome
  for Testing on a GitHub runner).
- Named sessions live in a private per-user directory
  (`$XDG_RUNTIME_DIR/navigera` or `$TMPDIR/navigera-<uid>`, mode 0700) instead
  of `/tmp/navigera-<name>.sock`, so another user can't squat a session's
  socket; the log is 0600 and doesn't follow symlinks.
- `install.sh` and `install.ps1` verify the release's SHA-256 checksum.
- The skill tells agents to treat page text as data, not instructions.

## [0.4.0] - 2026-10-09

First public release.

### Added

- Named sessions: a warm browser behind a local socket, one shell command per
  step (`navigera -s <name> start`, then `goto`, `ax`, `click`, …, `quit`).
- `ax`: the page as a compact accessibility tree with `[ref=N]` handles,
  including iframes (cross-origin too) and open shadow DOM; links carry their
  `url`.
- Element commands by ref, CSS selector or visible text, with auto-wait;
  trusted mouse and keyboard input; tabs, dialogs, popups, uploads,
  screenshots.
- `serve`: a JSON-lines protocol on stdin/stdout; a line holding a JSON array
  runs as a batch.
- `eval --file <path>` and `eval -` (script from stdin).
- `--attach` (your running Chrome 144+) and `--profile` (a persistent
  navigera browser).
- An agent skill compiled into the binary (`navigera skill`,
  `navigera install-skill`).
- Prebuilt binaries for Linux (x86_64, aarch64; static), macOS (arm64,
  x86_64) and Windows (x64); install scripts for sh and PowerShell; packages
  for crates.io, npm, PyPI, Homebrew and Scoop.

[0.10.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.10.0
[0.9.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.9.0
[0.8.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.8.0
[0.7.1]: https://github.com/andrey-usa/navigera/releases/tag/v0.7.1
[0.7.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.7.0
[0.6.5]: https://github.com/andrey-usa/navigera/releases/tag/v0.6.5
[0.6.4]: https://github.com/andrey-usa/navigera/releases/tag/v0.6.4
[0.6.3]: https://github.com/andrey-usa/navigera/releases/tag/v0.6.3
[0.6.2]: https://github.com/andrey-usa/navigera/releases/tag/v0.6.2
[0.6.1]: https://github.com/andrey-usa/navigera/releases/tag/v0.6.1
[0.6.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.6.0
[0.5.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.5.0
[0.4.1]: https://github.com/andrey-usa/navigera/releases/tag/v0.4.1
