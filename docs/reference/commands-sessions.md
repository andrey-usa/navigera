# Sessions and tabs

Commands that open, end and look after a session, its tabs and its browser.

## start

Opens a browser session and leaves it running in the background. Every later command with the same `-s` name uses it.

<!-- run -->
```console
$ navigera -s shop start
{"session":"shop"}
```

By default the browser has no window and shares one process with your other sessions.

| Option | What it does |
|---|---|
| `--idle <seconds>` | Ends the session after this long without a command (600 by default; 0 means never) |
| `--parent <pid>` | Ends it when that process exits, such as your agent's |
| `--own-browser` | Gives the session a browser to itself |
| `--natural` | Looks like Chrome with a window: [natural mode](../concepts/natural-mode.md) |
| `--download-dir <dir>` | Where downloads go |
| `--allow-domains <list>` | The only sites the session may reach: [limit where a session can go](../guides/allow-domains.md) |
| `--allow-domains-docs-only` | The same, for the pages you open but not for what they load |

To work in a browser of yours, see [hand the agent your browser](../guides/your-browser.md):

| Option | What it does |
|---|---|
| `--auto-connect` | Your running browser, whichever allows it |
| `--attach <where>` | One running browser: `chrome`, `edge`, a port, an address |
| `--tab current` | With either: the tab you are on, not a new window |
| `--profile <name>` | A browser with a profile that lasts. `--headless` hides it |
| `--from <browser>` | Copies your browser's sign-ins into that profile. `--from-profile <name>` picks which of its profiles |
| `--electron <app>` | [An Electron app](../concepts/electron.md). `--electron-arg <arg>` passes it an argument |

The [other options](flags.md), such as `--engine` and `--headed`, work here too.

## quit

Ends the session and closes its tabs. Another name for it is `close`.

A browser of yours stays open, with your tabs in it.

| Option | What it does |
|---|---|
| `--close-browser` | Closes the browser too, unless other sessions use it |
| `--keep-tabs` | In your browser: leaves the tabs navigera opened |

## status

Says which browser a session uses, and where it is.

```console
$ navigera -s shop --pretty status
{
  "attached": false,
  "browser": "shared (1 session)",
  "endpoint": "shared browser /home/you/run/navigera/browser-ded4f76a925aaa8f.sock",
  "engine": "chrome",
  "executable": "/usr/bin/google-chrome",
  "server": {
    "idle_s": 0,
    "parent": null,
    "pid": 21538,
    "started_at": 1798147366
  },
  "title": "",
  "url": "about:blank",
  "version": "0.21.0"
}
```

`browser` is `shared`, `own` or `attached`. In your own browser, `user_tabs` counts your other tabs. With `--allow-domains`, `denied` lists the sites that were refused.

## sessions

Lists every session on this machine, with its memory. It needs no `-s`.

```console
$ navigera --pretty sessions
{
  "memory_mib": 169.2,
  "sessions": [
    {
      "age_s": 0,
      "browser": "shared (1 session)",
      "idle_s": 0,
      "memory_mib": 1.8,
      "name": "shop",
      "pid": 21538,
      "state": "ready",
      "url": "about:blank"
    }
  ],
  "shared_browsers": [
    {
      "memory_mib": 167.4,
      "pid": 21544,
      "socket": "/home/you/run/navigera/browser-ded4f76a925aaa8f.sock"
    }
  ]
}
```

A session is `ready`, `busy` (a command is running) or `stale` (its process is gone).

| Option | What it does |
|---|---|
| `--clean` | Ends the sessions that were idle for 5 minutes, and tidies up after dead ones |
| `--idle <seconds>` | With `--clean`: another limit than 5 minutes |
| `--all` | With `--clean`: ends every session |

## reset

Starts over in the same browser: no cookies, no storage, no cache, one blank tab.

```console
$ navigera -s shop reset
{"active":0,"tabs":[{"active":true,"index":0,"target":"…","title":"about:blank","url":"about:blank"}]}
```

What you chose for the session stays: `set`, routes, scripts, `downloads --dir`, how dialogs are answered. `--all` drops those too. Chrome only.

## batch

Runs several commands in one call. For an agent that is one turn, not five.

```console
$ navigera -s shop batch - <<'EOF'
goto localhost:3000/login
fill --label Email demo@acme.test
fill --label Password hunter2
click --role button --name "Sign in"
EOF
{"tab":0,"tabs":1,"title":"Sign in — Acme Supply"}
{"title":"Your orders — Acme Supply","url":"http://localhost:3000/account"}
```

Each line is a command, written as in your terminal without `navigera -s shop`. The steps come from a file (`batch steps.txt`) or, with `-`, from what you pipe in.

Every line is checked before the first one runs. The batch stops at the first step that fails and says which one it was.

| Option | What it does |
|---|---|
| `--keep-going` | Runs the remaining steps after a failure |
| `--raw` | Prints each step's result on its own line |

## history

Lists what the session did, oldest first: pages opened, clicks, typing. It keeps the last 1,000 steps, and leaves out reads.

<!-- run: navigera -s shop reset -->
<!-- run: navigera -s shop history --clear -->
<!-- run: navigera -s shop goto localhost:3000/shop -->
<!-- run: navigera -s shop ax -->
<!-- run: navigera -s shop click --text "Add to cart" -->
```console
$ navigera -s shop --pretty history
{
  "history": [
    {
      "at": 1798148295935,
      "command": {
        "op": "goto",
        "url": "localhost:3000/shop"
      },
      "page": {
        "h1": "Shop",
        "status": [
          "Loading products…"
        ],
        "title": "Shop — Acme Supply"
      },
      "url": "http://localhost:3000/shop"
    },
    {
      "at": 1798148296485,
      "command": {
        "op": "click",
        "text": "Add to cart"
      },
      "page": {
        "h1": "Shop",
        "status": [
          "Showing 12 of 60 products"
        ],
        "title": "Shop — Acme Supply"
      },
      "url": "http://localhost:3000/shop"
    }
  ]
}
```

Each step on an element also says how to find that element again, so a test can be written from it. `--clear` empties the list.

## show and hide

`show` puts the session's browser on your screen, with the same tabs and sign-ins. `hide` takes it away again. Use it for a step only you can do: a sign-in, a code, a CAPTCHA.

```sh
navigera -s shop show
navigera -s shop hide
```

In your own browser, `show` brings the session's tab to the front and hands it to you.

## tab-new

Opens a tab and makes it the active one. Without an address, the tab is blank.

```console
$ navigera -s shop tab-new localhost:3000/docs
{"active":1,"tabs":[{"active":false,"index":0,"target":"…","title":"Shop — Acme Supply","url":"http://localhost:3000/shop"},{"active":true,"index":1,"target":"…","title":"Docs — Acme Supply","url":"http://localhost:3000/docs"}],"url":"http://localhost:3000/docs"}
```

A page that opens a tab by itself adds it here too, and the output says so.

## tab-list

Lists the session's tabs. In your own browser it also lists yours, under `user_tabs`, and marks the one you are looking at `current`.

## tab-select

Makes another tab the active one. Every command works on the active tab.

```console
$ navigera -s shop tab-select 0
{"tab":0,"tabs":2,"title":"Shop — Acme Supply","url":"http://localhost:3000/shop"}
```

It takes a tab's index, or its `target` id, which stays right when other tabs open and close. `tab-select current` is the tab you are on, in your own browser.

## tab-close

Closes the active tab, or the one you name: `tab-close 1`.

## dialog

Chooses how the session answers `alert`, `confirm` and `prompt` from now on. Without it, every dialog is accepted, and the output tells you what it said.

```console
$ navigera -s shop dialog --dismiss
{"dialogs":"dismiss"}
```

| Option | What it does |
|---|---|
| `--accept` | Presses OK (the default) |
| `--prompt-text <text>` | With `--accept`: what to type into a `prompt` |
| `--dismiss` | Presses Cancel |

A "Leave this page?" dialog is always accepted.

## profiles

Lists the browsers on your machine and their profiles, so you know what [`--attach` and `--from`](../guides/your-browser.md) can use. It needs no session.

## install-browser

Downloads a Chrome that navigera then uses: [Chrome for servers and CI](../concepts/browsers.md#chrome-for-servers-and-ci).

```sh
navigera install-browser
navigera install-browser chrome --channel beta
navigera install-browser --where
```

## install-skill and skill

`install-skill` writes navigera's guide where your agent looks for it. `skill` prints that guide.

```sh
navigera install-skill
```

| Option | Where it goes |
|---|---|
| none | `./.agents/skills`, for Gemini CLI, Codex, Cline, Kilo and others |
| `--claude` | `./.claude/skills` |
| `--continue` | `./.continue/skills` |
| `--global` | The same folder, under your home folder: for every project |
| `--dir <folder>` | A folder you choose |

## serve and mcp

Two ways to use navigera without a session name, each with a page of its own:

- `serve` takes commands from [your program](../guides/programs.md), over a pipe.
- `mcp` serves them as tools to [an app that speaks MCP](../agents/mcp.md). It takes the options of `start` that choose a browser, such as `--headed`, `--tab` and `--electron`, and the two for domains, `--allow-domains` and `--allow-domains-docs-only`.
