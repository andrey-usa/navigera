# navigera plugin

Browser automation for agents, driven from the shell. This plugin adds one
skill, `navigera`, that teaches an agent to use the
[navigera](https://github.com/andrey-usa/navigera) command-line tool: a
single native binary (Rust, no Node) that drives its own Chrome and
Electron apps over the DevTools Protocol. The skill covers driving
navigera's own browser; the full command reference is in the
[documentation](https://andrey-usa.github.io/navigera/).

What an agent gets:

- **Pages it can read cheaply.** A compact accessibility tree with
  `[ref=N]` handles instead of HTML or screenshots.
- **One command per step.** `click`, `fill`, `select`, `press`, `wait`,
  `screenshot`, tabs, iframes, shadow DOM and dialogs, against a warm
  session that keeps cookies between calls.
- **What changed, without asking.** Each action prints the lines of the
  page that changed, so the next read is usually not needed.
- **Known steps in one call.** `batch` runs several commands in one turn
  and stops at the first failure.

## Measured

Seven browser tasks, three runs each, in Claude Code (Sonnet 5.5), each
tool as its users get it: navigera as this plugin, agent-browser through
its own skill
([run 43674001255](https://github.com/andrey-usa/navigera/actions/runs/43674001255)):

| tool | tasks solved | median turns | median tokens | median time |
|---|---|---|---|---|
| navigera | 21/21 | 7 | 146.3K | 12.9 s |
| agent-browser 0.43.0 | 21/21 | 8 | 164.3K | 14 s |

Six browser tasks, eight runs each, a smaller model (DeepSeek-V4.1-Flash)
driving each tool through its own skill
([run 43061276529](https://github.com/andrey-usa/navigera/actions/runs/43061276529)):

| tool | tasks solved | median turns | median tokens | median time |
|---|---|---|---|---|
| navigera | 48/48 | 8 | 31.7K | 19 s |
| playwright-cli 0.1.24 | 48/48 | 12 | 75.7K | 28 s |
| agent-browser 0.42.0 | 48/48 | 14 | 96.3K | 28 s |

Per-operation timings, the method, and the operations where another tool
is faster are published with every release:
[Benchmarks](https://andrey-usa.github.io/navigera/benchmarks/results.html).

## Install

Install the plugin from the Claude plugin directory, or from the
project's own marketplace in Claude Code:

```
/plugin install navigera --marketplace andrey-usa/navigera
```

Before Claude Code 2.1.275: `/plugin marketplace add andrey-usa/navigera`,
then `/plugin install navigera@navigera`.

The skill needs the `navigera` binary on the machine. Its first step
checks for it and, when it is missing, asks the user to install it
from the project's install instructions
(https://andrey-usa.github.io/navigera/). The skill downloads nothing
itself. The same binary is the `navigera` package on
[crates.io](https://crates.io/crates/navigera),
[npm](https://www.npmjs.com/package/navigera) and
[PyPI](https://pypi.org/project/navigera/).

## What this plugin runs and fetches

- The plugin itself is text: `SKILL.md` and its reference pages. It has no
  hooks, no MCP server and no scripts.
- The skill tells the agent to run `navigera` commands in the shell. The
  binary is installed by the user, from the project's install
  instructions; the skill fetches no code.
- navigera starts its own Chrome: a system install it finds on the
  machine, or one at a path passed with `start --chromium`. It sends
  nothing anywhere itself: network traffic is the browser loading the
  pages the agent opens, plus two requests Chrome makes to Google at
  each start that no setting turns off (its account list and its
  messaging check-in; no page data in either).

## Privacy and terms

navigera collects nothing: it runs on your machine, with no account,
telemetry or server of its own. What the agent reads through it goes to
the model provider you use, under that provider's policy.
[Privacy policy](https://andrey-usa.github.io/navigera/project/privacy.html)
· [Terms of use](https://andrey-usa.github.io/navigera/project/terms.html)

## More

- [Documentation](https://andrey-usa.github.io/navigera/)
- [Skill, as a page](https://andrey-usa.github.io/navigera/agents/skill.html)
- [MCP server](https://andrey-usa.github.io/navigera/agents/mcp.html), for
  clients without a shell
- [Issues](https://github.com/andrey-usa/navigera/issues)

MIT licensed.
