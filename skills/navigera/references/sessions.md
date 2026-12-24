# Shell commands, not a wrapper script

Don't write a Python/Node wrapper around `navigera serve`: a direct call
costs ~3 ms more than a pipe, a wrapper costs model turns to write and debug,
and a script that starts its own `serve` relaunches the browser (losing its
cookies) on every run. Data from many elements: one `eval` returning JSON.
The same commands over a list of URLs: a shell loop. `navigera serve` (JSON
lines on stdin: https://navigera.dev/guides/programs.md) is for hundreds of steps with no decision
between them, from a program you are already writing. If a command fails,
read its error and fix the command.

## The user's own browser (their logins and settings)

```bash
# List the user's browsers and profiles that can be handed over
navigera profiles

# Start in one of four ways:
# 1. Their running browser, the same as --attach. In Chrome 144+ they turn on
#    chrome://inspect/#remote-debugging once, then click Allow.
navigera -s me start --auto-connect
# 2. The tab they are on, with no window of your own
navigera -s me start --auto-connect --tab current
# 3. A browser of your own that starts with a copy of their sign-ins
navigera -s me start --profile agent --from chrome
# 4. A separate browser: sign in once, it stays open between sessions
navigera -s me start --profile work

# List your tabs, then theirs under user_tabs ("current": true: they are on it)
navigera -s me tab-list
# Work in the tab they are on, or give a target id from user_tabs
navigera -s me tab-select current
# Bring your tab to the front for them. It is theirs now: quit leaves it open.
navigera -s me show
# Close your own tabs and leave theirs. --keep-tabs leaves yours open too;
# --close-browser closes the browser.
navigera -s me quit
```

In their browser navigera opens a window of its own behind theirs, and
never brings a tab forward by itself, so their keyboard and view stay where
they are; a tab behind another still reads and takes clicks and typing.
When they say "this page" or "my tab", `tab-select current` works in the tab
they are on: it stays theirs, and `quit` leaves it open. To hand them
something you opened, `show` it. `start --natural` helps when a site treats headless browsers
differently. A step only the person can do (a login, 2FA, a CAPTCHA):
`navigera -s me show` puts the browser on their screen with its tabs and
sign-ins; tell them what to do, `wait --url /dashboard --timeout-ms
300000`, then `hide` and carry on.

## Sessions

- The browser, its tabs and cookies persist between commands of a session.
  `-s` is short for `--session`. An idle session shuts down after 10 min
  (`start --idle <s>`); `start --parent <pid>` ends it when that process
  (your agent) exits.
- Several agents at once: give each its own `-s` name. Sessions share one
  browser, each in its own context (cookies, storage, tabs apart); two
  agents on one name would drive one browser. `navigera sessions` lists them
  with their memory; `sessions --clean` quits the idle ones.
