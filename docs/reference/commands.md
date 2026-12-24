# Commands

Every command navigera has, by what you want to do. Each name links to how it works, its options and an example.

A command has this shape:

```sh
navigera -s <session> <command> [what it acts on] [options]
```

`-s` names the session, and the session keeps the browser open between commands. `navigera help <command>` prints the same facts in your terminal.

## Start and stop

| Command | What it does |
|---|---|
| [`start`](commands-sessions.md#start) | Opens a browser session |
| [`quit`](commands-sessions.md#quit) | Ends it |
| [`status`](commands-sessions.md#status) | Says which browser a session uses and where it is |
| [`sessions`](commands-sessions.md#sessions) | Lists the sessions that are running, and cleans up |
| [`reset`](commands-sessions.md#reset) | Starts over in the same browser: no cookies, one blank tab |
| [`batch`](commands-sessions.md#batch) | Runs several commands in one call |
| [`history`](commands-sessions.md#history) | Lists what the session did |
| [`show`, `hide`](commands-sessions.md#show-and-hide) | Puts the browser on your screen, and back |

## Go somewhere

| Command | What it does |
|---|---|
| [`goto`](commands-read.md#goto) | Opens a page |
| [`back`, `forward`, `reload`](commands-read.md#back-forward-and-reload) | As in any browser |
| [`tab-new`](commands-sessions.md#tab-new), [`tab-list`](commands-sessions.md#tab-list), [`tab-select`](commands-sessions.md#tab-select), [`tab-close`](commands-sessions.md#tab-close) | Tabs |

## Read the page

| Command | What it does |
|---|---|
| [`ax`](commands-read.md#ax) | The page as an outline, with a number on everything you can use |
| [`text`](commands-read.md#text) | The page's words, or the passages that mention something |
| [`get`](commands-read.md#get) | One value: a text, a field, an attribute, a count |
| [`is`](commands-read.md#is) | Yes or no: visible, enabled, checked |
| [`title`, `url`](commands-read.md#title-and-url) | What they say |
| [`eval`](commands-read.md#eval) | The result of some JavaScript |
| [`locate`](commands-read.md#locate) | How to find an element again |
| [`console`, `errors`](commands-read.md#console-and-errors) | What the page logged |
| [`network`](commands-read.md#network) | What the page fetched |

## Act on the page

| Command | What it does |
|---|---|
| [`click`](commands-act.md#click), [`dblclick`](commands-act.md#dblclick), [`hover`](commands-act.md#hover) | The mouse |
| [`fill`](commands-act.md#fill), [`type`](commands-act.md#type), [`insert-text`](commands-act.md#insert-text) | Text in a field |
| [`press`](commands-act.md#press), [`keydown`, `keyup`](commands-act.md#keydown-and-keyup) | Keys |
| [`select`](commands-act.md#select), [`check`, `uncheck`](commands-act.md#check-and-uncheck) | Drop-downs and checkboxes |
| [`scroll`](commands-act.md#scroll), [`drag`](commands-act.md#drag), [`mouse`](commands-act.md#mouse), [`focus`](commands-act.md#focus) | Everything else a hand does |
| [`wait`](commands-act.md#wait) | Waits for something to be true |
| [`dialog`](commands-sessions.md#dialog) | How to answer the page's dialogs |
| [`webmcp-list`, `webmcp-call`](commands-state.md#webmcp-list-and-webmcp-call) | The tools a page offers to agents |

## Pictures and files

| Command | What it does |
|---|---|
| [`screenshot`](commands-files.md#screenshot) | A picture of the page, or of one element |
| [`pdf`](commands-files.md#pdf) | The page as a PDF |
| [`screencast`](commands-files.md#screencast) | A recording you can play |
| [`upload`](commands-files.md#upload) | Puts a file into the page |
| [`downloads`](commands-files.md#downloads) | What the page saved, and where |

## Sign-ins and requests

| Command | What it does |
|---|---|
| [`state`](commands-state.md#state) | Saves a sign-in to a file, and loads it |
| [`cookies`](commands-state.md#cookies), [`storage`](commands-state.md#storage) | Reads and changes them |
| [`totp`](commands-state.md#totp), [`passkey`](commands-state.md#passkey) | Two-factor codes, and passkeys without a person |
| [`http`](commands-state.md#http) | Calls an API as the signed-in user |
| [`route`, `unroute`](commands-state.md#route) | Fails, fakes or changes a request |

## Emulate and check

| Command | What it does |
|---|---|
| [`set`](commands-emulate.md#set) | A phone, dark mode, a slow network, a place, a language |
| [`clock`](commands-emulate.md#clock) | The page's time |
| [`init-script`](commands-emulate.md#init-script) | Your script, before the page's own |
| [`a11y`](commands-emulate.md#a11y) | Accessibility problems |
| [`vitals`](commands-emulate.md#vitals) | How fast the page is |
| [`cdp`](commands-emulate.md#cdp) | Any DevTools command |

## Setup

| Command | What it does |
|---|---|
| [`install-browser`](commands-sessions.md#install-browser) | Downloads a Chrome for navigera |
| [`install-skill`, `skill`](commands-sessions.md#install-skill-and-skill) | The guide for your agent |
| [`profiles`](commands-sessions.md#profiles) | Lists the browsers and profiles you could hand over |
| [`serve`](../guides/programs.md) | Takes commands as JSON on a pipe |
| [`mcp`](../agents/mcp.md) | Serves the commands as MCP tools |

## Other names

If you know these commands from another tool, its name for them works here too:

| You type | It runs |
|---|---|
| `navigate` | `goto` |
| `snapshot` | `ax` |
| `evaluate` | `eval` |
| `close` | `quit` |
| `close-page` | `tab-close` |
| `drag-drop` | `drag` |
| `cookie` | `cookies` |
| `emulate` | `set` |
| `addinitscript` | `init-script` |
| `webauthn` | `passkey` |
| `accessibility`, `audit` | `a11y` |
| `web-vitals` | `vitals` |
