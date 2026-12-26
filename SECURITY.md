# Security

Report a vulnerability privately, through [GitHub security advisories](https://github.com/andrey-usa/navigera/security/advisories/new), and not in a public issue. Fixes go into the latest release.

## What protects you

navigera runs a real browser for an agent, and the agent opens pages nobody has checked. This is what stands between them and you.

### From the pages it opens

- Chrome's sandbox stays on. navigera leaves it off only where Chrome can't have one: as root, in some containers, or when you set `NAVIGERA_NO_SANDBOX=1`. If Chrome reports that a machine has no sandbox, navigera says so.
- On Linux and macOS, navigera talks to Chrome over a private pipe, so there is no port to connect to. On Windows there is one, and Chrome turns away every web page that tries it.
- Nothing leaves your computer except what the browser itself sends.

navigera remembers that a machine has no sandbox, until the browser changes or the machine restarts. To make it try again, delete the `no-sandbox-*` file in the session folder.

### From other people on the same computer

- On Linux and macOS, only you can open the folder with the sessions and their logs. navigera refuses to use it if it is a symlink, or belongs to someone else.
- On Windows, a session listens on a local port, and drops any program that doesn't open with the session's secret token. The token is in your own temporary folder.
- Behind a proxy, a session with `--allow-domains`, or with a login in the proxy's address, opens a local port for its browser. On Linux, other people's programs can't use that login. On macOS and Windows they could, while the session runs.

### From a changed download

The install scripts compare the download with the SHA-256 published for the release. Release files also carry GitHub's build attestation, which you can check:

```sh
gh attestation verify navigera-x86_64-unknown-linux-musl.tar.gz -R andrey-usa/navigera
```

### From an agent that goes too far

- [`--allow-domains`](docs/guides/allow-domains.md) keeps a session's pages to the sites you list. The guide also says [where it covers less](docs/guides/allow-domains.md#where-it-covers-less) and [what it doesn't stop](docs/guides/allow-domains.md#what-it-doesnt-stop). With `--allow-domains-docs-only` it limits only the pages you open, and doesn't keep data in.
- [Over MCP](docs/agents/mcp.md#what-it-cant-touch), tools can only read and write files in the folder your app has open. `file:` pages and the browser's own pages don't open.

## What to look out for

### Your own browser

With `--attach` and `--auto-connect`, the agent sees the address and title of every tab you have open, and can work in any of them as you. navigera never closes your tabs. With `--allow-domains`, tabs on other sites are counted but not shown.

### DevTools ports

A `--profile` browser, a session on Windows and `--transport ws` open a DevTools port on your computer. Chrome asks for no password there, so any program on the machine can drive that browser. A `--profile` browser stays open with your sign-ins in it. On a shared machine, close it with `quit --close-browser`.

### Text on pages

A page can hold text written to mislead an agent. The skill and the MCP server tell the agent to treat page text as data. What it does in the end is up to the agent, and to what you let it do without asking.

### Tools a page offers

`webmcp-call` refuses a tool that the page doesn't mark as read-only, until you add `--confirm`. The mark is the page's own word. JavaScript run with `eval` can call page tools without this check.

### Commands with no limits

`eval` runs any JavaScript in the page, and `upload` sends any file you name. That is what they are for.
