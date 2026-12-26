# Options and environment variables

Options that work with every command, and the variables that set them once for a whole shell.

## For every command

You can write these before or after the command.

| Option | What it does | Variable |
|---|---|---|
| `-s <name>`, `--session <name>` | Which session. A value with a slash is a path | `NAVIGERA_SESSION` |
| `--output <form>` | `compact`, `raw` or `json`: see [output](output.md) | `NAVIGERA_OUTPUT` |
| `--raw`, `--compact` | Short for the first two | |
| `--pretty` | JSON over several lines | |
| `--timeout-ms <ms>` | After a command on an element: how long to wait for it (5,000). Before the command: how long a page may take to open (35,000) | |
| `--wait-ms <ms>` | How long commands wait for an element (5,000). With `start`, for the whole session | `NAVIGERA_WAIT_MS` |
| `-h`, `--help`, `help <command>` | Help | |
| `-V`, `--version` | The version | |

A variable saves you from repeating an option:

<!-- run -->
```console
$ export NAVIGERA_SESSION=shop
$ navigera start
{"session":"shop"}
$ navigera goto localhost:3000/shop
{"title":"Shop — Acme Supply"}
```

## When a session starts

These go with `start`, `serve` and `mcp`.

| Option | What it does | Variable |
|---|---|---|
| `--headed` | Shows the browser window | |
| `--engine <name>` | `chrome`, `lightpanda`, `moli`, `obscura`, `firefox`, `safari` or `safari-preview` | `NAVIGERA_ENGINE` |
| `--chromium <path>` | The browser to run | `NAVIGERA_CHROMIUM`, `CHROME_BIN` |
| `--natural` | [Natural mode](../concepts/natural-mode.md) | `NAVIGERA_NATURAL=1` |
| `--own-browser` | A browser for this session alone | `NAVIGERA_SHARED_BROWSER=0` |
| `--idle-timeout-s <s>`, or `start --idle <s>` | Ends the session after this long without a command (600) | |
| `--parent <pid>` | Ends it with that process | `NAVIGERA_PARENT_PID` |
| `--download-dir <dir>` | Where downloads go | `NAVIGERA_DOWNLOAD_DIR` |
| `--allow-domains <list>` | [The only sites its pages may reach](../guides/allow-domains.md) | `NAVIGERA_ALLOW_DOMAINS` |
| `--auto-connect` | [Your running browser](../guides/your-browser.md) | `NAVIGERA_AUTO_CONNECT=1` |
| `--attach <where>` | One running browser | `NAVIGERA_ATTACH` |
| `--profile <name>` | A browser of its own that [keeps its sign-ins](../guides/your-browser.md#give-it-a-copy-of-your-sign-ins) | |
| `--webdriver <url>` | [A WebDriver server](../concepts/webdriver.md#any-webdriver-server) | `NAVIGERA_WEBDRIVER` |
| `--transport ws` | A DevTools port, where a pipe is the default | `NAVIGERA_CDP_TRANSPORT` |

An option on the command line wins over its variable. There is no config file.

## Browsers

| Variable | What it does |
|---|---|
| `LIGHTPANDA_BIN`, `MOLI_BIN`, `OBSCURA_BIN`, `NAVIGERA_FIREFOX` | Where these browsers are, if they aren't on your `PATH` |
| `NAVIGERA_BROWSERS` | Where `install-browser` keeps its downloads |
| `NAVIGERA_EXTRA_FLAGS` | More flags for Chrome, with spaces between them. For a proxy: `--proxy-server=host:3128` |
| `NAVIGERA_DROP_FLAGS` | Flags of navigera's own to leave out, with commas between them |
| `NAVIGERA_NO_SANDBOX=1` | Starts Chrome without its sandbox, and without the warning |
| `NAVIGERA_PROFILE_DIR` | Where temporary profiles go |
| `NAVIGERA_SHARED_GRACE_S` | How long the shared browser stays after its last session (30 seconds) |

On Linux, Chrome goes out through the proxy that `https_proxy` and `http_proxy` name, and straight to the sites in `no_proxy`. A session keeps the ones it was started with. If the proxy wants a login, put the name and password in its address: `https_proxy=http://ada:secret@proxy.example.com:3128`. On macOS and Windows, Chrome uses the proxy you set in the system.

## MCP

| Variable | What it does |
|---|---|
| `NAVIGERA_MCP_ALLOW_FILES=1` | Lets the tools use files outside the project folder, and open `file:` pages |
| `NAVIGERA_MCP_ALLOW_CDP=1` | Lets them send DevTools commands |

## Sharing a session name

Two programs that use one session name drive one browser, and get in each other's way. navigera notices when a different program takes over and says so in a note. `NAVIGERA_CALLER=<name>` tells it who you are, where it can't see that by itself (macOS and Windows).

The variables for debugging are in [under the hood](../concepts/internals.md#switches-for-debugging).
