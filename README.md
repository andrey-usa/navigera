<h1 align="center"><picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/andrey-usa/navigera/master/assets/brand/wordmark-dark.svg"><img alt="navigera" src="https://raw.githubusercontent.com/andrey-usa/navigera/master/assets/brand/wordmark.svg" width="360"></picture></h1>

**Fast and token-efficient for agents. Easy for you.** navigera drives Chrome
from the command line. Open pages, click, fill in forms and call APIs. Your AI
agent, your scripts and you all use the same short commands.

```console
$ navigera -s shop click 116
~ link "Cart 1" [ref=35] url=/cart
+ status: Added to cart
```

- **Short answers.** A page comes back as a compact outline, with a number
  on everything you can click or fill in. Once `ax` has read the page, each
  action prints only what it changed.
- **The page and its API, in one session.** Sign in once on the page, then
  call the API as the same user with `navigera http`. The cookies stay in
  the browser.
- **What your users see.** Phone sizes, dark mode, slow networks, console
  errors, accessibility checks and page speed.
- **Step in at any time.** `show` puts the browser on your screen for a
  login or a code; `hide` sends it back to work.
- **Measured.** Fastest of six tools in [13 of 16 timed calls](https://navigera.dev/benchmarks/operations.html).
  A median agent task takes 30.8K tokens, against 103.0K with playwright-cli
  and 135.2K with agent-browser
  ([run](https://github.com/andrey-usa/navigera/actions/runs/51189648624)).
  First page open in 0.31 s; the next agent tool takes 0.73 s
  ([run](https://github.com/andrey-usa/navigera/actions/runs/51485704073)).
- **One native binary.** No Node, no account, no telemetry. MIT license.

> Less memory, less compute, less energy. More done.

[![CI](https://github.com/andrey-usa/navigera/actions/workflows/ci.yml/badge.svg)](https://github.com/andrey-usa/navigera/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/navigera.svg)](https://crates.io/crates/navigera)
[![npm](https://img.shields.io/npm/v/navigera.svg)](https://www.npmjs.com/package/navigera)
[![PyPI](https://img.shields.io/pypi/v/navigera.svg)](https://pypi.org/project/navigera/)

## Install

On macOS and Linux:

```sh
curl -fsSL https://navigera.dev/install.sh | sh
```

On Windows, in PowerShell:

```powershell
irm https://navigera.dev/install.ps1 | iex
```

Or with a package manager. Cargo builds navigera from source; the others bring
the finished program.

| Channel | Command |
|---|---|
| npm | `npm install -g navigera` (or `npx navigera …`) |
| pip / uv | `pip install navigera` · `uv tool install navigera` |
| Cargo | `cargo install --locked navigera` |
| Homebrew | `brew install andrey-usa/tap/navigera` |
| Scoop | `scoop bucket add andrey-usa https://github.com/andrey-usa/scoop-bucket` then `scoop install navigera` |

Then teach your agent to use it. Run the line for yours, in your project's
folder:

```sh
# Codex, Gemini CLI, Cline, Kilo and others
navigera install-skill
# Claude Code
navigera install-skill --claude
# Continue
navigera install-skill --continue
```

On a server without a browser, `navigera install-browser` downloads one.
Platforms, updates and removal are on the [install page](https://navigera.dev/start/install.html).

## Quick start

```console
$ navigera -s work start
{"session":"work"}
$ navigera -s work goto https://example.com
{"title":"Example Domain"}
$ navigera -s work title
Example Domain
$ navigera -s work quit
{"bye":true}
```

`start` opens a browser without a window and keeps it running. The commands
after it use the same browser, until `quit`. `-s work` is the session's name.

For a longer tour, take [your first session](https://navigera.dev/start/tutorial.html):
five minutes in a practice shop. `navigera --help` lists every command.

## For AI agents

Add what fits your agent:

| Your agent | What to add |
|---|---|
| Runs shell commands: Claude Code, Codex, Gemini CLI and others | [The skill](https://navigera.dev/agents/skill.html): `navigera install-skill` |
| Takes its tools over MCP: Cursor, VS Code, Claude Desktop and others | [The MCP server](https://navigera.dev/agents/mcp.html): `navigera mcp` |

Claude Code can take the skill as a plugin too:
`/plugin install navigera --marketplace andrey-usa/navigera`. In the MCP
Registry, navigera is `io.github.andrey-usa/navigera`.

The agent opens a page, reads its outline, acts on a number in it, and gets
back what changed. navigera does what the agent asks, never what a page says.

An agent can read these docs as markdown:
[llms.txt](https://navigera.dev/llms.txt) lists every page.

[![navigera on Glama](https://glama.ai/mcp/servers/andrey-usa/navigera/badges/score.svg)](https://glama.ai/mcp/servers/andrey-usa/navigera)

## Supported browsers

Each browser is built for different work. Pick the one that fits the job. The
commands stay the same.

| Browser | Good for | How to start it |
|---|---|---|
| **Chrome**: full-featured | Tests, screenshots, video, signed-in work | The default ([which one it picks](https://navigera.dev/concepts/browsers.html#which-chrome-it-picks)) |
| **Lightpanda**: light | Reading many pages with little memory | `--engine lightpanda` |
| **Moli**: compact | Tabs and screenshots without a window | `--engine moli` |

navigera also drives Chromium, Edge and Brave (`--chromium <path>`), Firefox
(`--engine firefox`), Safari on macOS (`--engine safari`) and
[Electron apps](https://navigera.dev/concepts/electron.html). For servers and
CI there is chrome-headless-shell, Chrome's own build without a window
(`navigera install-browser`).

Its support for Lightpanda, Moli, Firefox, Safari and other WebDriver servers
(`--webdriver <url>`) is experimental: the everyday commands work there.

Every push runs the full test suite on the current Chrome and the three
versions before it, and on GitHub's macOS and Windows machines. More on
[supported browsers](https://navigera.dev/concepts/browsers.html).

## Benchmarks

The same steps in every tool, one call at a time, as an agent takes them ([run 51485704073](https://github.com/andrey-usa/navigera/actions/runs/51485704073), 2026-12-24):

| Tool | First page open | Each step after | Memory with eight agents |
|---|---:|---:|---:|
| navigera | 0.31 s | 25 ms | 636 MB |
| agent-browser 0.45.0 | 0.73 s | 35 ms | 2,227 MB |
| Chrome DevTools MCP 1.17.0 `--slim` | 0.92 s | 26 ms | 2,338 MB |
| Playwright MCP 0.0.88 | 0.93 s | 375 ms | 2,292 MB |
| Chrome DevTools MCP 1.17.0 | 1.07 s | 194 ms | 2,462 MB |
| playwright-cli 0.1.27 | 1.28 s | 749 ms | 2,285 MB |
| browser-use 1.0.12 | 1.30 s | 355 ms | 608 MB |

From your own program, a whole session takes 0.55 s with navigera and 0.70 s with go-rod, the fastest library here.

Other tools did better on 7 measures on Chrome and 9 on Firefox. [Which ones, and why](https://navigera.dev/benchmarks/losses.html) · [All results, and how they are measured](https://navigera.dev/benchmarks/results.html)

## Documentation

<!-- Written by docs-site/build.py from docs-site/site.toml: edit that, then run it with --write. -->

All of it is at [navigera.dev/docs.html](https://navigera.dev/docs.html):

- [Start](https://navigera.dev/docs.html#start): install it, and order something in a practice shop.
- [Guides](https://navigera.dev/docs.html#guides): one for each task, such as your own browser, sign-ins, several agents or a mocked server.
- [Concepts](https://navigera.dev/docs.html#concepts): how navigera works, what it waits for, and what each browser is good for.
- [Reference](https://navigera.dev/docs.html#reference): every command, option and error message.
- [Agents](https://navigera.dev/docs.html#agents): the skill and the MCP server, and which one fits your agent.
- [Benchmarks](https://navigera.dev/docs.html#benchmarks): speed, memory and tokens, and where other tools do better.
- [Project](https://navigera.dev/docs.html#project): the changelog, how to contribute, security and privacy.

## Contributing

Bug reports and pull requests are welcome.
[CONTRIBUTING.md](https://github.com/andrey-usa/navigera/blob/master/CONTRIBUTING.md)
shows how to build navigera, test it and measure a change.

## License

MIT: [LICENSE](https://github.com/andrey-usa/navigera/blob/master/LICENSE).
`a11y` runs axe-core (Deque Systems), carried unmodified in `vendor/axe-core`
under the Mozilla Public License 2.0, its licenses beside it.
