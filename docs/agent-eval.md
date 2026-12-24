# Agent eval: how a generic agent copes with each tool

Benchmarks time scripted steps. The agent eval asks the question that
matters for agents: can a generic coding agent, given only the tool and its
own documentation, finish real tasks? [`agent-eval.yml`](../.github/workflows/agent-eval.yml)
runs [Gemini CLI](https://github.com/google-gemini/gemini-cli) headless on a
free-tier API key against the local Acme Supply site, with **navigera**,
**playwright-cli** and **agent-browser** in turn:

- **skilled:** the tool is installed and its vendor's own Agent Skill is in
  the workspace (`.agents/skills/`);
- **onboard:** the agent gets only the tool's name and repository URL and
  must install it from its docs, then do a short task.

The six tasks are a price lookup, a purchase with a coupon and an iframe
payment form, a login plus a paginated order table, docs in a new tab with a
collapsed FAQ, a support form inside an iframe, and four named changes on a
170-line settings form that must leave everything else as it was. Success is judged from
the site's recorded state and the final answer, never from the agent's
claim. Every run also records model requests, tokens, shell commands and
off-tool workarounds (curl, ad-hoc scripts). Model, prompt template, Chrome
and site are identical across tools. `os: windows` (or `both`) runs the same
jobs on Windows runners, where the agent's shell is PowerShell.

The three tools run as parallel jobs. Keys live in the `main` environment,
one slot per tool, because Gemini's free quota is per Google Cloud project:
`GEMINI_API_KEY` (navigera), `GEMINI_API_KEY_2` (agent-browser) and
`GEMINI_API_KEY_3` (playwright-cli). An empty slot falls back to
`GEMINI_API_KEY`. Without any key only the scripted baseline runs: it checks
the site, the success checks and the harness with known-good navigera
command plans. Runs that die on a model quota or outage are reported as
**⚠ infra**, not counted as a tool failure.

`agent: openai` runs the same tasks, prompt, turn limit and timeout with
any OpenAI-compatible model instead of Gemini CLI (DeepSeek-V4.1-Flash
through SiliconFlow by default; `OPENAI_BASE_URL`, `SILICONFLOW_API_KEY`), so
a result can be checked against a second model family.

`--agent claude` runs Claude Code headless, fresh configuration per run,
each tool as its users get it: navigera's plugin, agent-browser's,
playwright-cli's and browser-use's own skills, and three MCP servers in Claude Code's config
(`playwright-mcp`, `chrome-devtools-mcp`, and `chrome-devtools-mcp-slim`,
its own three-tool mode). browser-use attaches to a Chrome the harness
starts before the clock (the other tools start theirs inside the run), and
its reports to its vendor are off. Web tools are off; the cost is Claude Code's figure. The workflow's
`agent: claude` needs `ANTHROPIC_API_KEY` in the main environment (the
agent's shell never sees it); locally, Claude Code's own sign-in works:

```sh
CHROME_BIN=/path/to/chrome python3 bench/agent-eval/run.py --agent claude \
  --model claude-sonnet-5-5 --tools navigera,agent-browser --reps 3 --out /tmp/eval-claude
```

The agent reads navigera's default output, as a user's agent does. Until
2026-11-11 its shell inherited the harness's own `NAVIGERA_OUTPUT=json`, so
the runs below that date measured navigera on JSON lines, without the
report of what an action changed. The report also has a cost table (new
input, output, how much text the tools printed, and an estimate at list
prices): cached input costs a fiftieth of new input, so a token
total says little about spend. `endpoint: openrouter` with `rates` runs
the same sessions on a model SiliconFlow does not serve.

### Six tasks, three tools, each with its own skill

DeepSeek-V4.1-Flash, skilled mode, the six tasks 8 times per tool on
Linux, navigera next 4caaca4 against agent-browser 0.42.0 and
playwright-cli 0.1.24 (their latest releases), each tool with its
vendor's skill (run
[43061276529](https://github.com/andrey-usa/navigera/actions/runs/43061276529),
2026-11-11). The harness's own tables:

| tool | passed | median model turns | median shell cmds | median tokens | median wall |
|---|---|---|---|---|---|
| `navigera` | 48/48 | 8 | 8 | 31,730 | 19 s |
| `agent-browser` | 48/48 | 14 | 13 | 96,320 | 28 s |
| `playwright-cli` | 48/48 | 12 | 10 | 75,744 | 28 s |

Per task, median turns, estimated cost (m$) and wall time:

| task | `navigera` | `agent-browser` | `playwright-cli` |
|---|---|---|---|
| lookup | 5, 0.93, 11 s | 12, 2.12, 15 s | 9, 2.79, 23 s |
| purchase | 16, 3.31, 52 s | 21, 5.17, 69 s | 22, 6.53, 90 s |
| account | 10, 2.27, 24 s | 16, 3.59, 30 s | 14, 3.53, 26 s |
| docs | 6, 1.18, 13 s | 10, 2.34, 17 s | 9, 2.60, 23 s |
| support | 7, 1.19, 12 s | 14, 2.70, 26 s | 10, 2.20, 23 s |
| preferences | 12, 2.65, 26 s | 15, 4.52, 31 s | 14, 4.82, 41 s |

Cost is estimated at list prices, not billed. navigera had the fewest
turns, the lowest cost and the shortest time on every task; the closest
is account's wall time (24 s against 26 s). Earlier runs are not
comparable: the preferences page showed the defaults after a save (an
agent that reloaded to check failed: 3 of 8 in run 42978179657), and a
task could attach to a session an earlier task left running.

### One model, six tools

DeepSeek-V4.1-Flash drives each tool through one shell function on a local
shop the harness serves: a search, an order form, a price table and a
catalog that loads in pages. Success is judged from what the site recorded
(the search run, the order placed) and from the final answer, never from
the agent's claim; the table and the catalog are drawn per session, so no
file holds an answer. CLI tools run without a shell (the command must start
with the tool, one per call), MCP servers get one `tools/call` per call,
and every tool starts on the home page. Four tasks, 12 reps each, the tools
at their latest npm releases; medians over each tool's 48 sessions
([`llm-bench.yml`](https://github.com/andrey-usa/navigera/blob/master/.github/workflows/llm-bench.yml),
run [45687455711](https://github.com/andrey-usa/navigera/actions/runs/45687455711),
2026-11-25, on `next`).
Cost is the harness's estimate at SiliconFlow's list prices (per million
tokens: $0.15 uncached input, $0.003 cached input, $0.60 output), not a bill:

| tool | success | median turns | median tokens per session [IQR] | mean tokens | estimated $ for the 48 sessions |
|---|---|---|---|---|---|
| `navigera`, `batch` allowed | 48/48 | **5** | **5,302** [4,091–10,851] | 9,093 | $0.0320 |
| `navigera` | 48/48 | 6.5 | 7,668 [5,071–9,858] | **8,598** | **$0.0301** |
| `agent-browser` 0.44.0 | 48/48 | 7.5 | 8,034 [6,092–11,388] | 11,030 | $0.0328 |
| `playwright-cli` 0.1.25 | 48/48 | 7.5 | 10,262 [7,232–12,851] | 11,544 | $0.0351 |
| Playwright MCP 0.0.86 | 48/48 | 8.5 | 15,290 [9,374–20,744] | 15,693 | $0.0457 |
| Chrome DevTools MCP 1.14.0 | 48/48 | 10 | 14,852 [11,112–22,718] | 16,302 | $0.0473 |

Per task, the lowest median tokens: `navigera` with `batch` on search
(4.0K) and the order form (5.0K), `navigera` without it on the table
(4.5K) and the catalog (12.9K). The best other tool on each is
agent-browser on search (6.8K), the form (9.6K) and the catalog (18.4K),
and Playwright MCP on the table (5.7K); `navigera` without `batch` is
under it on all four.

What navigera lost: with `batch` allowed it has the fewest turns and the
lowest median, but not the lowest mean or cost: on the catalog, which loads
in pages, its median is 16.0K against 12.9K without `batch`, and one of
its sessions read 76.2K. Without `batch`, its median is 4.6% under
agent-browser's (7,668 against 8,034, inside each other's IQR). Catalog
sessions vary up to seven times between reps, so close rows can swap
places between runs. Earlier runs of the same harness: 7,906 tokens a
session without `batch` and 5,094 with it, agent-browser 0.41.2 8,035 (run
[42228800128](https://github.com/andrey-usa/navigera/actions/runs/42228800128));
8,705 and 11,689 on 2026-11-03 (run
[41579693623](https://github.com/andrey-usa/navigera/actions/runs/41579693623));
16,661 and 12,755 against navigera 0.7.1 (run
[41568863979](https://github.com/andrey-usa/navigera/actions/runs/41568863979)).
Since 0.7.1 an action says what it changed on the page, so the agent sees
the result of a click without another look, and a list item is one line of
the tree instead of three.

**0.5.0 (2026-10-22)**, skilled, the six tasks twice per tool:

- DeepSeek-V4.1-Flash (run 39699303497): navigera passed 12/12 at a median
  50K tokens and 9 model turns; playwright-cli 11/12 (96K),
  agent-browser 12/12 (153K).
- Gemini 3.5 Flash-Lite (run 39691538974): navigera 12/12 at 127K.
- On Lightpanda, in the same two runs, navigera passed 12/12 with each model
  (121K and 167K tokens).

**0.4.1 (2026-10-14)**, Gemini 3.5 Flash-Lite, skilled: navigera passed 10/10
runs of the five tasks (2 each), median 7 model turns and 103K tokens.

**0.3.0 vs 0.2.1, same model, launched together** (purchase + account, 2
runs each, all passed): `ax` now waits for data a page is still fetching,
and the skill teaches chaining sure steps in one shell call. Median model
turns 18 → 10, median tokens 288K → 167K; every 0.3.0 run used fewer tokens
than every 0.2.1 run of the same task.
The scripted session didn't slow down: 0.51 s vs 0.49 s, cold start 0.23 s
both.

**Natural checks** ([`agent-check.yml`](../.github/workflows/agent-check.yml),
every master push, PRs and nightly): Gemini is told in plain words to buy
something with navigera and its skill. On the local shop, once on Linux
and once on Windows through PowerShell (real checks, judged from the
recorded order), and once on Sauce Labs' public demo
shop [saucedemo.com](https://www.saucedemo.com), which exists for automation
practice and takes no real payment (informational, judged from the
confirmation and the order total).
