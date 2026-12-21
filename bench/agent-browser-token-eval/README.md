# agent-browser token eval

Token-cost head-to-head between navigera (MCP) and agent-browser
(CLI + skill) on three live tasks, one driver model, both arms run
here under identical conditions. agent-browser publishes no
head-to-head benchmark numbers — its `benchmarks/` compares its own
daemons on command latency and its `evals/` tests skill loading — so
the token leg replicates the three-task shape used for the Glazyr
comparison, and the smoke dispatch also runs agent-browser's eight
latency scenarios (`benchmarks/scenarios.ts`) for both CLIs.

- Tasks: Hacker News top story's first comment quoted exactly;
  Wikipedia best-selling video games top 3 rows; MDN `text-wrap:
  balance` line limits in Chromium vs Firefox. Ground truth is
  captured live before every run; a run counts only if correct.
- navigera arm: `npx -y navigera@0.20.0 mcp`, tools verbatim from
  `tools/list`.
- agent-browser arm: one shell tool, commands restricted to
  `agent-browser` (the skill stub's `allowed-tools`), system prompt
  carries the installed `skills/agent-browser/SKILL.md` stub and the
  model loads the core guide via `agent-browser skills get core`
  itself. All tokens count, skill text included. A fresh
  `AGENT_BROWSER_SESSION` per run isolates runs.
- Driver `anthropic/claude-sonnet-5` via OpenRouter; tokens summed
  from API usage; $4 spend cap per dispatch; arms serialized.
- Latency leg (smoke, no spend): navigate / snapshot / screenshot /
  evaluate / click / fill / agent-loop / full-workflow on their form
  fixture, 1 warmup + 10 iterations, median and stdev. Deviations:
  screenshot writes to a path on both CLIs (theirs prints base64),
  fill value varies per iteration, navigera equivalents are
  `goto`/`ax`/`screenshot --path`/`eval`/`click --selector`/
  `fill --selector --value`, each command a fresh CLI process
  against a warm session, as theirs is.

`config.json` selects smoke vs paid run, arms, tasks and reps; a
push to the experiment branch is the dispatch.
