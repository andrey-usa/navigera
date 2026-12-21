# AssistantBench eval

Runs AssistantBench tasks (Yoran et al., EMNLP 2024) with
`anthropic/claude-sonnet-5` driving navigera 0.20.0 over MCP, one
fresh MCP server per task, bounded concurrency.

AssistantBench has 214 tasks: 33 dev tasks with public answers and
181 test tasks whose answers are withheld and scored only through
the project leaderboard. Dev answers are graded locally with the
paper metric (string token F1, order-of-magnitude numeric score,
list/dict composition), following the inspect_evals
`assistant_bench` scorer. Test answers are recorded as ungraded
predictions; nothing is submitted anywhere by this harness.

## Protocol (fixed before results)

- Driver: anthropic/claude-sonnet-5 via OpenRouter,
  `max_tokens=4096` per turn (in-flight credit reservation cap),
  402/429 backoff; credit deaths are infrastructure failures.
- Per task: at most 35 model turns, 900 s wall, $0.60 model cost.
  Tool results are capped at 40,000 chars. Prompt caching is on
  (breakpoints on system, task, and the latest tool result), so
  history is kept verbatim; without caching, all but the 8 most
  recent tool results would be stubbed out instead.
- The agent has no search API; it searches by navigating to a
  search engine. It must end with `The final answer is: ...`, or an
  empty answer to abstain instead of guessing.
- Exact match is normalized string equality with the gold answer;
  full credit is a partial-credit score of 1.0. Both are recorded.
- Total spend cap for the whole exercise: $25 including smoke and
  invalid dispatches. Each dispatch carries its own spend cap in
  `config.json`; tasks not started because a cap is reached are
  listed as skipped, never silently dropped.
- Order of work: no-spend smoke, one paid pilot dev task, the
  remaining dev tasks, then test tasks only while the projected
  total (actual dev spend + test projection at the dev $/task rate)
  stays inside the cap. If the full test split does not fit, the
  test subset is a prefix of a deterministic hash order interleaved
  proportionally across the test_general/test_expert strata
  (`order: "hash"`), chosen before seeing test outcomes, and
  labeled a subset.
- Only harness/key failures (402/429 after retries, MCP server
  death) are infrastructure exclusions. A site being down, slow, or
  blocking the browser is a task outcome.

Amendment after the first dev batch (19 of 32 tasks hit the turn
cap with no answer, answer rate 34%): the prompt now states the
turn budget and economical-extraction guidance, tool results are
capped at 16,000 chars, and hitting the turn cap triggers one
tool-free final-answer call from findings so far. The amended
protocol is validated on four turn-capped dev tasks, then the full
dev split is re-run under it for the headline score; all spend
counts toward the cap.

`config.json` selects the mode and task slice; a push to the
experiment branch touching this directory is the dispatch. Results
land in the workflow artifact as `results.json`, rewritten after
every completed task so a timed-out batch keeps its records.
