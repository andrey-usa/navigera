# Browser-use token eval

Browser-use's own published benchmark is BU Bench V2.1
(browser-use/benchmark, release v2.1.1): 200 long multi-step web
tasks, encrypted task set, weighted-rubric findings judge, 60 minutes
per task, default executor BrowserCode with a separate judge model.
Their historical 60-task cut reports mean rubric scores around 50%
for frontier models at roughly $0.50-$5 per task. Replicating even a
small faithful subset with a second arm and a judge does not fit a
$4-per-dispatch cap, so this harness runs the pre-registered fallback:
the same three-task token test run against Glazyr on 2026-12-21.

- Hacker News: quote the top story's first comment.
- Wikipedia: top 3 rows of the best-selling video games table.
- MDN: the `text-wrap: balance` line limits for Chromium and Firefox.

Three runs per task per arm, both arms run here under identical
conditions: same driver model (`anthropic/claude-sonnet-5` via
OpenRouter), same task prompts, ground truth captured live before
every run (Hacker News also after), a run counts only if the answer
is right, token counts summed from the API response usage of every
model turn, runs sequential under a $4 spend cap per dispatch.

Arms: navigera 0.20.0 over MCP driven by the loop in `run.py`;
browser-use 1.0.12 (Python `Agent`, its own loop) with
`ChatOpenAI(model, base_url=<local counting proxy>)` forwarding to
OpenRouter, driving local headless Chrome. The proxy records usage
per model call and enforces the cap. No cloud browser, no judge
model: grading is the deterministic grader from the Glazyr test,
with wrong-answer controls in smoke mode. Browser-use's
built-in judge is disabled (`judge=False`) for the same reason;
all other agent settings are the library defaults.

`config.json` selects the mode: `smoke` (no model spend) or `run`
(the paid runs, one arm per dispatch). A push to the experiment
branch dispatches `.github/workflows/browser-use-token-eval.yml`.
