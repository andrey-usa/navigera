# Shell commands, not a wrapper script

Don't write a Python/Node wrapper around `navigera serve`: a direct call
costs ~3 ms more than a pipe, a wrapper costs model turns to write and debug,
and a script that starts its own `serve` relaunches the browser (losing its
cookies) on every run. Data from many elements: one `eval` returning JSON.
The same commands over a list of URLs: a shell loop. `navigera serve` (JSON
lines on stdin: https://navigera.dev/guides/programs.md) is for hundreds of steps with no decision
between them, from a program you are already writing. If a command fails,
read its error and fix the command.

## Your own browser

`start` launches navigera's own headless Chrome with a profile of its
own. The browser, its tabs and its cookies persist between commands
of a session.

```bash
# Start navigera's own browser with a fresh profile
navigera -s work start
# Or with a profile of navigera's own that is kept: sign in to the site under
# test once, and later sessions are signed in
navigera -s work start --profile work
navigera -s work tab-list               # the session's tabs
navigera -s work tab-select 0           # work in another of them
navigera -s work show                   # put the browser window on screen
navigera -s work quit                   # end the session
```

A step only the person can do (signing in to a test account, a 2FA
code): `show` puts navigera's browser window on their screen; tell
them what to do, `wait --url /dashboard --timeout-ms 300000`, then
`hide` and carry on.

## Sessions

- The browser, its tabs and cookies persist between commands of a session.
  `-s` is short for `--session`. An idle session shuts down after 10 min
  (`start --idle <s>`); `start --parent <pid>` ends it when that process
  (your agent) exits.
- Several agents at once: give each its own `-s` name. Sessions share one
  browser, each in its own context (cookies, storage, tabs apart); two
  agents on one name would drive one browser. `navigera sessions` lists them
  with their memory; `sessions --clean` quits the idle ones.
