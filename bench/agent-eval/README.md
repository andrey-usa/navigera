# Agent eval

Can a generic coding agent finish real tasks with a browser tool, given only
the tool and its own documentation? `run.py` gives an agent the tasks in
`tasks.json` on the local Acme Supply shop (`bench/site/server.py`) and
judges the result from what the shop recorded and from the final answer.
The published results: [Real tasks with an AI model](../../docs/agent-eval.md).

## Run it

```sh
# navigera's own command plans, with no model: checks the shop, the judge and the harness
python3 bench/agent-eval/run.py --agent scripted --tools navigera --out /tmp/eval

# Claude Code, signed in on this machine
CHROME_BIN=/path/to/chrome python3 bench/agent-eval/run.py --agent claude \
  --model claude-sonnet-5-5 --tools navigera,agent-browser --reps 3 --out /tmp/eval-claude

# any OpenAI-compatible model (OPENAI_BASE_URL, OPENAI_API_KEY)
python3 bench/agent-eval/run.py --agent openai --model <id> --tools navigera --out /tmp/eval-openai
```

In CI: Actions → agent-eval → Run workflow
([`agent-eval.yml`](../../.github/workflows/agent-eval.yml), whose comments
name every input). Each tool is a job of its own, and a report job joins them.

## Two modes

- `skilled`: the tool is installed, and the skill its vendor publishes is in the workspace.
- `onboard`: the agent gets the tool's name and repository, installs it from its docs, and does a short task.

Model, prompt, turn limit, time limit, Chrome and the shop are the same for
every tool. Each run also records the model's requests, its tokens, its shell
commands, and work done around the tool (curl, scripts of its own).

## Which agent

| `--agent` | What drives the tool | Key, in the `main` environment |
|---|---|---|
| `gemini` | Gemini CLI, headless | `GEMINI_API_KEY` (navigera), `GEMINI_API_KEY_2` (agent-browser), `GEMINI_API_KEY_3` (playwright-cli): the free quota is per Google Cloud project, and an empty one falls back to the first |
| `openai` | One shell tool, from any OpenAI-compatible endpoint | `SILICONFLOW_API_KEY`, `OPENROUTER_API_KEY` or `DEEPINFRA_API_KEY`, by `endpoint` |
| `claude` | Claude Code, with a fresh configuration for each run | `ANTHROPIC_API_KEY` |
| `scripted` | No model: the command plans in `run.py` | none |

With `claude` each tool is set up as its users have it: a plugin, a skill, or
an MCP server (`playwright-mcp`, `chrome-devtools-mcp`,
`chrome-devtools-mcp-slim`). browser-use attaches to a Chrome started before
the clock.

## Reading a report

- A run that dies on a model quota or an outage says **⚠ infra** and doesn't count against the tool.
- The cost table is an estimate at list prices. Cached input costs a small part of new input, so a total of tokens says little about money.
- Runs from before 2026-11-11 measured navigera on JSON lines, because the agent's shell inherited `NAVIGERA_OUTPUT=json` from the harness. Don't compare them with later ones.
