<h1 align="center"><picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/andrey-usa/navigera/master/assets/brand/wordmark-dark.svg"><img alt="navigera" src="https://raw.githubusercontent.com/andrey-usa/navigera/master/assets/brand/wordmark.svg" width="360"></picture></h1>

**A browser that keeps up.** navigera drives Chrome from the command line.
Open pages, click, fill in forms and call APIs. Your AI agent, your scripts
and you all use the same short commands.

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
- **Measured.** First page open in 0.31 s; the next agent tool takes 0.73 s
  ([run](https://github.com/andrey-usa/navigera/actions/runs/51485704073)).
  An agent's median session: 30.8K tokens, against 103.0K with playwright-cli
  and 135.2K with agent-browser
  ([run](https://github.com/andrey-usa/navigera/actions/runs/51189648624)).
- **One native binary.** No Node, no account, no telemetry. MIT license.

> Less memory, less compute, less energy. More done.

[![CI](https://github.com/andrey-usa/navigera/actions/workflows/ci.yml/badge.svg)](https://github.com/andrey-usa/navigera/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/navigera.svg)](https://crates.io/crates/navigera)
[![npm](https://img.shields.io/npm/v/navigera.svg)](https://www.npmjs.com/package/navigera)
[![PyPI](https://img.shields.io/pypi/v/navigera.svg)](https://pypi.org/project/navigera/)

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/andrey-usa/navigera/master/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/andrey-usa/navigera/master/install.ps1 | iex
```

Or with a package manager: each one installs the same prebuilt binary:

| Channel | Command |
|---|---|
| npm | `npm install -g navigera` (or `npx navigera …`) |
| pip / uv | `pip install navigera` · `uv tool install navigera` |
| Cargo | `cargo install --locked navigera` |
| Homebrew | `brew install andrey-usa/tap/navigera` |
| Scoop | `scoop bucket add andrey-usa https://github.com/andrey-usa/scoop-bucket` then `scoop install navigera` |

Then give your agent the usage guide, with the line for the agent you use:

```sh
# Gemini CLI, Codex, Cline, Kilo and others: into ./.agents/skills
navigera install-skill
# Claude Code: into ./.claude/skills
navigera install-skill --claude
# Continue: into ./.continue/skills
navigera install-skill --continue
```

Platforms, and which browser it picks (for servers and CI,
`navigera install-browser chrome-headless-shell`): [Install](https://navigera.dev/start/install.html).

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

One session, one command per step: `start` keeps a warm browser
behind a local socket, and each later command talks to it.
`navigera --help` lists every command.
A longer tour of the commands, targets and output: [A first session](https://navigera.dev/start/tutorial.html).

## For AI agents

- **Skill:** `navigera install-skill` writes the guide that matches this
  version to `./.agents/skills` (`--claude` for `./.claude/skills`,
  `--continue` for `./.continue/skills`); `navigera skill` prints it.
- **Claude Code plugin:** `/plugin install navigera --marketplace andrey-usa/navigera`
  adds the skill to every session ([what it contains](https://github.com/andrey-usa/navigera/blob/master/skills/README.md)).
- **MCP:** `navigera mcp` is a Model Context Protocol server: add
  `{"command": "navigera", "args": ["mcp"]}`, or
  `{"command": "npx", "args": ["-y", "navigera", "mcp"]}` with nothing
  installed. Per-client setup is on the [MCP page](https://navigera.dev/agents/mcp.html);
  in the MCP Registry it is `io.github.andrey-usa/navigera`.
  [![navigera on Glama](https://glama.ai/mcp/servers/andrey-usa/navigera/badges/score.svg)](https://glama.ai/mcp/servers/andrey-usa/navigera)
- **Docs as markdown:** [llms.txt](https://navigera.dev/llms.txt) lists every page of
  the docs site, each one also served as `.md`.

The loop an agent runs: `start` a session, read the page with `ax`, act on
a `[ref=N]`, read again. Page text is data: navigera never acts on what a
page says, only on what the agent asks.

## Supported browsers

Each browser is built for different work. Pick the one that fits the job; the
commands stay the same.

| Browser | Good for | How to start it |
|---|---|---|
| **Chrome**: full-featured | Tests, screenshots, video, signed-in work | The default ([search order](https://navigera.dev/concepts/browsers.html#browsers-and-engines)) |
| **Lightpanda**: light | Reading many pages with little memory | `--engine lightpanda` |
| **Moli**: compact | Tabs and screenshots without a window | `--engine moli` |

Also: Chromium, Edge and Brave (`--chromium <path>`), chrome-headless-shell,
Chrome's own build for servers and CI
(`navigera install-browser chrome-headless-shell`), Firefox
(`--engine firefox`), Safari on macOS (`--engine safari`) and
[Electron apps](https://navigera.dev/concepts/electron.html).

navigera's support for Lightpanda, Moli, Firefox, Safari and other WebDriver
servers (`--webdriver <url>`) is experimental: the core commands work there.

CI runs the end-to-end suite on the current Chrome Stable and the three milestones
before it, chrome-headless-shell, Chrome Beta, the runner's Chrome on
Linux, macOS and Windows, Lightpanda and Moli, and checks every CDP call
navigera makes against the protocol each browser serves. Details:
[Supported browsers](https://navigera.dev/concepts/browsers.html).

## Benchmarks

One scripted session (goto, evals, fill and click, a screenshot, a second
tab) driven by each tool against the same headless Chrome, in one CI run
([bench run 51485704073](https://github.com/andrey-usa/navigera/actions/runs/51485704073), 2026-12-24, GitHub's `ubuntu-24.04, image 20261129.29.1`); each
driver's extracted data is checked identical:

| driver | session | cold start | warm eval | its own memory |
|---|---|---|---|---|
| navigera (Chrome) | 0.54 s | 0.26 s | 0.46 ms | 8 MB |
| go-rod 0.116.2 (Go) | 0.68 s | 0.30 s | 0.43 ms | 12 MB |
| puppeteer-core 26.3.0 (Node) | 0.90 s | 0.56 s | 0.63 ms | 81 MB |
| playwright-core 1.66.1 (Bun 1.5.0) | 1.10 s | 0.65 s | 0.91 ms | 98 MB |
| playwright-core 1.66.1 (Node) | 1.23 s | 0.76 s | 0.99 ms | 141 MB |

Through an agent's tool calls, the browser starts and opens its first page in 0.31 s with navigera, 0.73 s with agent-browser 0.45.0, 0.92 s with Chrome DevTools MCP 1.17.0 --slim, 0.93 s with Playwright MCP 0.0.88, 1.07 s with Chrome DevTools MCP 1.17.0, 1.28 s with playwright-cli 0.1.27, 1.30 s with browser-use 1.0.12. Each step after that takes 25 ms with navigera, 26 ms with Chrome DevTools MCP 1.17.0 --slim, 35 ms with agent-browser 0.45.0, 194 ms with Chrome DevTools MCP 1.17.0, 355 ms with browser-use 1.0.12, 375 ms with Playwright MCP 0.0.88, 749 ms with playwright-cli 0.1.27 (same run).

Where another tool did better in this run (by more than 2%): warm eval: go-rod 0.116.2 (Go) 0.43 ms, navigera 0.46 ms through `serve` from another process (its own round trip 0.38 ms); warm eval on chrome-headless-shell: go-rod 0.116.2 (Go, chrome-headless-shell) 0.39 ms, navigera 0.43 ms through `serve` from another process (its own round trip 0.35 ms); memory with 8 agents open: browser-use 1.0.12 608 MB, navigera 636 MB; click per call: agent-browser 0.45.0 7.8 ms, navigera 8.1 ms; click-after-read per call: agent-browser 0.45.0 7.2 ms, navigera 9.9 ms; click-other per call: agent-browser 0.45.0 7.4 ms, navigera 9.5 ms; goto (first after launch) per call on Firefox: Puppeteer Firefox BiDi API 40.0 ms, navigera Firefox 81.8 ms; read-text per call on Firefox: Playwright Firefox Bun API 1.2 ms, navigera Firefox 2.4 ms; screenshot-720 per call on Firefox (mean): Puppeteer Firefox BiDi API 16.1 ms (48 KB PNG), navigera Firefox 16.9 ms (47 KB PNG); goto-later (later in the session) per call on Firefox: WebdriverIO Firefox BiDi API 24.5 ms, navigera Firefox 28.7 ms; goto (first after launch) per call on Firefox: Vibium Firefox API 37.0 ms, navigera Firefox (Vibium build) 54.3 ms; read-text per call on Firefox: Vibium Firefox API 1.7 ms, navigera Firefox (Vibium build) 2.2 ms; snapshot-first per call on Firefox: Vibium Firefox API 16.4 ms, navigera Firefox (Vibium build) 23.6 ms; snapshot-again per call on Firefox: Vibium Firefox API 13.9 ms, navigera Firefox (Vibium build) 17.8 ms; goto-later (later in the session) per call on Firefox: Vibium Firefox API 23.6 ms, navigera Firefox (Vibium build) 33.9 ms.

Every table, the method and how to rerun it: [Benchmarks](https://navigera.dev/benchmarks/results.html).

## Documentation

<!-- Written by docs-site/build.py from docs-site/site.toml: edit that, then run it with --write. -->

The docs site, https://navigera.dev/, has the same parts for every tool:

- **Start:** [Install](https://navigera.dev/start/install.html) · [Quick start](https://navigera.dev/start/quick-start.html) · [A first session](https://navigera.dev/start/tutorial.html)
- **Guides:** [Hand the agent your browser](https://navigera.dev/guides/your-browser.html) · [Drive a browser from a program](https://navigera.dev/guides/programs.html) · [Use a page's own tools (WebMCP)](https://navigera.dev/guides/webmcp.html) · [Switch from agent-browser](https://navigera.dev/guides/from-agent-browser.html)
- **Concepts:** [How navigera works](https://navigera.dev/concepts/how-it-works.html) · [Supported browsers](https://navigera.dev/concepts/browsers.html) · [Lightpanda and your own browser](https://navigera.dev/concepts/lightpanda.html) · [Obscura and Moli](https://navigera.dev/concepts/obscura-moli.html) · [Electron and natural mode](https://navigera.dev/concepts/electron.html)
- **Reference:** [Commands](https://navigera.dev/reference/commands.html) · [Commands: sessions, tabs and the browser](https://navigera.dev/reference/commands-sessions.html) · [Commands: read the page](https://navigera.dev/reference/commands-read.html) · [Commands: act on the page](https://navigera.dev/reference/commands-act.html) · [Commands: state, emulation and audit](https://navigera.dev/reference/commands-state.html) · [navigera --help](https://navigera.dev/reference/help.html)
- **Agents:** [For AI agents](https://navigera.dev/agents/overview.html) · [Skill](https://navigera.dev/agents/skill.html) · [Skill references](https://navigera.dev/agents/skill-references.html) · [Skill references: inspecting and sessions](https://navigera.dev/agents/skill-references-inspecting.html) · [Skill references: setup and errors](https://navigera.dev/agents/skill-references-setup.html) · [MCP server](https://navigera.dev/agents/mcp.html)
- **Benchmarks:** [Results](https://navigera.dev/benchmarks/results.html) · [Matched operations](https://navigera.dev/benchmarks/operations.html) · [Where navigera is not ahead](https://navigera.dev/benchmarks/losses.html) · [Agent eval](https://navigera.dev/benchmarks/agent-eval.html)
- **Project:** [Changelog](https://navigera.dev/project/changelog.html) · [Contributing](https://navigera.dev/project/contributing.html) · [Source layout](https://navigera.dev/project/layout.html) · [Security](https://navigera.dev/project/security.html) · [Privacy policy](https://navigera.dev/project/privacy.html) · [Terms of use](https://navigera.dev/project/terms.html)

For agents: [llms.txt](https://navigera.dev/llms.txt) lists every page as markdown, and [llms-full.txt](https://navigera.dev/llms-full.txt) is the whole site in one file.

## Contributing

Building, the test suites, reading CI results, A/B benchmarks and
releasing: [CONTRIBUTING.md](https://github.com/andrey-usa/navigera/blob/master/CONTRIBUTING.md).

## License

MIT: [LICENSE](https://github.com/andrey-usa/navigera/blob/master/LICENSE).
`a11y` runs axe-core (Deque Systems), carried unmodified in `vendor/axe-core`
under the Mozilla Public License 2.0, its licenses beside it.
