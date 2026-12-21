# WorkArena L1 eval over navigera MCP

WorkArena (Drouin et al., ICML 2024) L1: 33 atomic ServiceNow tasks
(forms, lists, knowledge base, service catalog, menus, dashboards).
Each episode sets up state on a pooled ServiceNow instance from the
gated `ServiceNow/WorkArena-Instances` dataset, logs a Playwright
page in as a fresh task user, attaches navigera MCP to that exact
tab over CDP, lets the driver model act through navigera tools for
at most 15 model turns, and grades with the task's own
`validate(page, chat_messages)` before teardown.

`config.json` selects the mode: `smoke` (no model spend; instance
pool fetch, scripted snapshot, no-op/oracle grader controls on a
form task and a knowledge task) or `run` (paid episodes, 33 tasks
category-interleaved x `reps` seeds, spend caps in the config).

Keys: `OPENROUTER_API_KEY` and `HUGGING_FACE_HUB_TOKEN` in the
`main` environment. Results land in `results.json` as a workflow
artifact; instance URLs and credentials are never recorded.
