# MCP token eval

Token cost of the same three live browsing tasks through two MCP
browser servers, driven by one model under identical conditions:

- Hacker News: quote the top story's first comment.
- Wikipedia: top 3 rows of the best-selling video games table.
- MDN: the `text-wrap: balance` line limits for Chromium and Firefox.

Three runs per task per arm. Ground truth is captured live before every
run (Hacker News also after, since the top story can move mid-run); a
run counts only if the answer is right. Token counts are summed from
the API response usage of every model turn. Tools are taken verbatim
from each server's `tools/list`; the system prompt and task prompts are
identical for both arms; runs are sequential under a spend cap.

`config.json` selects the mode: `smoke` (no model spend — key
headroom, grader controls, live ground truth, a scripted navigate per
task per arm) or `run` (the paid runs). A push to the experiment
branch dispatches `.github/workflows/mcp-token-eval.yml`.
