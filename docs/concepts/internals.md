# Under the hood

How the parts of navigera fit together, for people who debug a session or work on the code. You don't need any of this to use it.

## The connection to Chrome

On Linux and macOS navigera talks to Chrome over a private pipe (`--remote-debugging-pipe`). Chrome opens no port, and it exits when navigera does.

On Windows it uses a DevTools WebSocket on the local machine, and Chrome runs in a job object that closes it with navigera. `--transport ws` does the same on Linux and macOS, for when another tool has to attach.

On the pipe, messages are in Chrome's binary form (CBOR), which takes Chrome less work to write than JSON. You notice it on very large pages: with 60,000 elements the first `ax` took 527 ms, and 790 ms with JSON ([run 47196876508](https://github.com/andrey-usa/navigera/actions/runs/47196876508)).

## The shared browser

The first session starts a small host process, `navigera … browser-host`, which launches the browser and keeps it. Sessions reach the host through a socket in your private session folder, never through a DevTools port.

Each session has a DevTools session of its own. The host passes commands and answers along, and a session can address only what it opened. When a session's connection closes, for any reason, its pages close with it.

A headless browser holds each tab that a page opens until navigera watches it and it has your settings, such as a header or a mock. A browser with a window does so once you set something.

The host lets every other session's tabs go at once. If a session hangs, only its own tabs wait, and what it hasn't read yet is kept for it, up to 64 MB.

Sessions share a browser when these are the same:

- navigera's version and the browser's file;
- headless or not, natural mode or not;
- the extra Chrome flags;
- the time zone in the environment they start in;
- on Linux, the proxy and the language there too, and the network (`ip netns`).

`--attach`, `--profile`, `--electron`, `--transport ws`, Lightpanda, Moli and Obscura always get a browser of their own.

## After a crash

navigera keeps a copy of each session's cookies and localStorage in memory. It takes a new one when the session has been idle for a second. If the browser dies, the next command starts it again and puts this back, with your tabs at their last addresses.

Some things can't come back: the history of a tab, scroll positions, typed text, sessionStorage, refs and logs. The output lists what was lost. A command that was running at the time fails and isn't run again. A second crash within 10 seconds ends the session.

## Where the outline comes from

`ax` reads Chrome's accessibility tree, one call for each frame, plus one DOM snapshot that shows what is clickable. A page of more than 3,000 nodes is read from that snapshot alone, which is much quicker.

The snapshot doesn't cover a few things: closed shadow roots, the inner parts of date and time fields, and that a `<dialog>` is modal. `NAVIGERA_AX_SOURCE=chrome` reads every page the long way.

After you type into a field on a large page, navigera doesn't read it all again. A small journal in the page records what changed, and the report comes from there. `NAVIGERA_CHANGE_JOURNAL=0` turns the journal off.

## Session files

A session is a socket in a folder only you can enter:

| System | Where |
|---|---|
| Linux, macOS | `$XDG_RUNTIME_DIR/navigera/<name>.sock`, or `navigera-<uid>` in the temp folder |
| Windows | `%TEMP%\navigera\`: a file with a local port and a secret token |

On Windows the server drops any client that doesn't open with the token, so a web page can't reach it.

Beside the socket is a log. When a session has stopped, the next command quotes the end of it, so you see why: idle too long, a crash, or `quit`.

## Switches for debugging

These variables make navigera tell you more. One of them records what it sends to the browser:

<!-- run -->
```console
$ NAVIGERA_CDP_TRACE=trace.jsonl navigera goto localhost:3000/shop
{"title":"Shop — Acme Supply"}
$ grep navigate trace.jsonl
{"method":"Page.navigate","params":{"url":"http://localhost:3000/shop"}}
```

| Variable | What it does |
|---|---|
| `NAVIGERA_VERBOSE=1` | Logs how the browser was launched |
| `NAVIGERA_CHROME_LOG=<file>` | Keeps the browser's own error output |
| `NAVIGERA_CDP_TRACE=<file>` | Records every DevTools command navigera sends, but not what you type or your passwords |
| `NAVIGERA_TIMINGS=1` | Prints how long each part of the launch took |
| `NAVIGERA_RSS_REPORT=1` | Prints navigera's peak memory when `serve` ends |
| `NAVIGERA_AX_SOURCE=both` | Prints the outline from both sources, to compare them |
| `NAVIGERA_CDP_CBOR=0` | Uses JSON on the pipe |
| `NAVIGERA_TRACE_EFFECT=1` | Adds what a click was seen to change, for the session you `start` with it |

Four more turn one behavior off, to tell navigera's part from the page's:

| Variable | What stops |
|---|---|
| `NAVIGERA_NO_NETWORK=1` | Watching requests: `network` stays empty, and reads don't wait for data |
| `NAVIGERA_NO_CLICK_CHECK=1` | Watching what a click changed: no `no_effect` |
| `NAVIGERA_CLICK_AGAIN=0` | The second click on a page that wasn't ready |
| `NAVIGERA_NO_DISCOVER=1` | Taking pop-ups in as tabs |

`NAVIGERA_SCREENSHOT_RESEND_MS` is how long a screenshot waits for Chrome before asking once more (400 ms). Chrome can lose one that is asked for while the page changes.

## WebDriver's rough edges

chromedriver 157 passes on a request body that isn't text as base64, but labels it as text. `network <n>` then shows that base64. Firefox labels it correctly.
