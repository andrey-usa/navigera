# Hand the agent your browser

Let an agent work where you are already signed in: in your own browser, in a copy of its profile, or with a saved sign-in.

| | What the agent gets | What you need |
|---|---|---|
| [Attach](#work-in-your-running-browser) | Your running browser, in a window of its own | Chrome 144 or later, and one click on Allow |
| [A copy](#give-it-a-copy-of-your-sign-ins) | A separate browser with your sign-ins copied in | Any Chrome, on the same computer |
| [A file](sign-in.md#save-a-sign-in) | The cookies and storage of one session | Nothing. It works on other machines and in CI |

> [!WARNING]
> In your own browser, the agent can see the address and title of every tab you have open, and can work in any of them as you. Use a copy or a file when that is more than it needs.

## Work in your running browser

Turn on remote debugging once: open `chrome://inspect/#remote-debugging` in Chrome and switch it on. Then:

```sh
navigera -s me start --auto-connect
```

Chrome asks you to allow the connection. After that the agent has a window of its own, opened behind yours, so the window you type in keeps the keyboard. `start` tells you which browser it found and how many tabs you have open.

`--auto-connect` takes the first of your browsers that allows it. To name one, use `--attach`:

| Write | It connects to |
|---|---|
| `--attach chrome` | Your Chrome. Also `edge`, `brave`, `beta`, `dev`, `canary`, `chromium`, `vivaldi`, `opera`, and `arc` on macOS |
| `--attach firefox` | [Your Firefox](../concepts/webdriver.md#firefox), if it was started for this |
| `--attach 9222` | A browser with a debugging port. `host:port` and `ws://…` work too |
| `--attach <folder>` | The browser that uses this profile folder |

`navigera profiles` lists your browsers and says which can be reached right now.

### Work in the tab you are on

```sh
navigera -s me start --auto-connect --tab current
```

The agent then works in your tab and opens no window. During a session, `tab-select current` goes to the tab you are looking at.

### What happens to your tabs

- `tab-list` shows them to the agent under `user_tabs`.
- `quit` closes the tabs navigera opened and leaves yours alone. `--keep-tabs` leaves both.
- The agent can work in a tab while you look at another one. [The page still sees that it is hidden](../reference/commands-sessions.md#tab-select).
- When the agent needs you to look at something, `show` brings its tab to the front. From then on that tab is yours.
- With [`--allow-domains`](allow-domains.md), tabs on other sites are only counted, never listed.

Chrome 136 to 143 can't be reached this way. Use a copy instead.

## Give it a copy of your sign-ins

This makes a second browser and copies your Chrome sign-ins into it:

```sh
navigera -s work start --profile agent --from chrome
```

It stays on your computer under the name `agent`. The next time, `start --profile agent` opens it again with everything in it.

| Option | What it does |
|---|---|
| `--from <browser>` | Which browser to copy: `chrome`, `beta`, `dev`, `canary`, `chromium`, `edge`, or a folder |
| `--from-profile <name>` | Which of its profiles, by name or email. The one you used last, if you leave it out |
| `--headless` | Hides the window, so it can run while you work |

Cookies, site storage, saved passwords, bookmarks and settings are copied. History, open tabs, extensions and caches are not. The copy opens only for you, on this computer, because the key to the passwords stays where your system keeps it.

Close Chrome before the copy on Windows, where it locks its cookies.

Without `--from`, `--profile work` is an empty browser that you sign in to once. It keeps what you do there. `quit` leaves it open, and `quit --close-browser` closes it.

## Use a browser in the cloud

A cloud service gives you an address that starts with `wss://`, often with a key in it. Read it into a variable, so the key stays out of your shell's history. In CI, set the variable from your secrets.

```sh
read -rs NAVIGERA_ATTACH    # paste the address, press Enter
export NAVIGERA_ATTACH
navigera -s cloud start
```

Then check the connection. The page is in the command, so no site is involved:

<!-- run -->
<!-- run: navigera -s cloud start -->
```console
$ navigera -s cloud goto "data:text/html,<title>Connected</title>"
{"title":"Connected"}
```

The browser runs on another machine, so a few things are different:

| | In the cloud |
|---|---|
| `localhost` | The cloud machine, not yours. A site on your computer needs an address the cloud can reach |
| `quit` | Closes navigera's tabs. The browser runs on, and may cost money, until you end it at the service |
| `upload` | Sends what is in your files, up to 50 MB. A folder can't be sent |
| `wait --download` | Brings the file to your computer, up to 50 MB |

Some cloud browsers save no downloads until you name a folder. Do it once, before the first download:

```sh
navigera -s cloud downloads --dir .
```

navigera checks the server's certificate. When it shows the address, it hides every part that may hold the key. If you are behind a proxy, it uses `HTTPS_PROXY` and `NO_PROXY`, as curl does.

Next: [limit where a session can go](allow-domains.md), before an agent works with your sign-ins.
