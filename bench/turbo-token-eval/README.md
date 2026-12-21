# Navigera vs turbo-browser-mcp — their fixture benchmark, both arms ours (2026-12-21)

Setup: turbo-browser-mcp 0.7.8 (repo HEAD 5edc854, 2026-12-15; published table is v0.7.6)
vs navigera 0.20.0, both via MCP stdio against the same local fixture server.
Fixtures replicated exactly from their `benchmarks/benchmark.mjs`
(dense sha256[:16] 50e6025ce26369f7, form 6b46f7e7ab068175).
Tokens tiktoken o200k_base, chars + tokens, median wall of 3 reps, fresh MCP
process per rep. Form/upload payload = JSON(args) + result text (their convention).
No model, $0 spend. Raw: results.json; harness: harness/run_bench.py.
Their own script also run 3x as-is: turbo-own-benchmark{,-2,-3}.txt.

## Their published numbers vs their own script at 0.7.8 (ours, 3 runs)

| Cell | Published (v0.7.6) | Their script at 0.7.8 |
|---|---|---|
| 140-button compact snapshot | 3,968 chars / 1,135 tok | 3,968 / 1,135 — reproduces |
| Post-click delta | 168 chars / 56 tok (−98.4%) | 3,956 chars / 1,108 tok (−69.1%) — does not reproduce |
| 10-field form | 1 turn / 811 tok | 811 tok — reproduces (baseline 12,263 direct / 73,010 cumulative vs published 12,197 / 72,614) |
| 48 KiB PDF disk path | 263 chars / 85 tok | ~221 chars / 70–72 tok (tmp path length) |
| Schema | 11 tools 2,443 compact tok; core 6 / 1,714 | identical |

Delta cause: the bench caps the first snapshot at maxChars=4000 (truncated,
~57 of 149 elements shown); elements beyond the cap then count as "new" in
onlyChanged, so the delta re-lists rows #48+. With an uncapped first snapshot
the delta mechanism works: 215 chars / 73 tok via MCP (169-char body).

## Both arms via MCP (ours)

| Cell | turbo 0.7.8 | navigera 0.20.0 | Read |
|---|---|---|---|
| Dense snapshot (their setting: turbo capped 4,000 chars, truncated) | 4,014 chars / 1,152 tok / 40 ms | 13,949 / 4,046 / 7 ms (full tree, all 140) | turbo smaller but incomplete; navigera limit=60: 2,864 / 859 / 5 ms |
| Dense snapshot uncapped (complete) | 10,605 / 2,889 / 35 ms | 13,949 / 4,046 / 7 ms | turbo 29% fewer tokens, navigera ~5x faster |
| Post-click read (their sequence) | click 28 tok + delta 1,125 tok, 300+23 ms | click change report 12 tok / 28 ms, same call | navigera wins as-benched |
| Post-click read (uncapped prior snapshot) | click 28 + delta 73 = 101 tok | 12 tok | navigera wins; turbo needs 2 calls |
| Full snapshot after click | 10,643 / 2,902 / 21 ms | 13,987 / 4,059 / 5 ms | turbo fewer tokens |
| 10-field form, 1 turn, verified snapshot (their cell) | args+result 845 tok / 527 ms | run default (full-page snapshot) 1,453 tok / 55 ms; lean+form-scoped snapshot result 416 tok (2 calls) | turbo wins their exact cell vs navigera default; navigera scoped path smaller |
| 10-field form, lean (no snapshot) | 503 tok / 504 ms | 287 tok / 48 ms | navigera wins |
| 48 KiB PDF upload (disk path) | 74 tok / 49 ms | 43 tok / 3 ms | both avoid Base64 (44,728 tok); navigera smaller/faster |
| Tool schema, compact (no annotations) | 11 tools / 2,443 tok; core 6 / 1,714 | 13 tools / 1,798 tok (+13 more via browser_more, 1,538, on demand) | navigera default smaller than turbo all; turbo core slightly smaller |
| Tool schema, full as listed | 2,549 tok | 2,149 tok | navigera smaller |
| Server instructions | 57 tok | 107 tok | turbo smaller |

Form correctness verified by DOM readback both arms (all 10 fields incl.
contenteditable, radio, checkboxes, select); upload verified name+49,152 bytes
both arms. Cumulative tokens: both form paths are 1 turn, so cumulative =
direct under their re-read model (vs their 11-turn baseline 73,010).

Design overlap: both already do post-action change reporting (navigera in the
action call itself; turbo as a separate onlyChanged read) and one-call form
batching (smart_fill_form vs browser_run) and disk-path upload. Genuine turbo
differences: submit guard on by default, delta Removed: list, compact
interactive-only snapshot format (29% fewer tokens than navigera's full tree
on this page). Genuine navigera differences: change report folded into the
action result, schema split (browser_more), ~5–10x faster ops on these cells.

Caveats: localhost fixtures, headless, one machine; turbo click includes its
settle wait (~300 ms) which navigera's click does not; snapshot completeness
differs in the capped cell; navigera refs grow within a long session
(snapshot 4,046 -> 4,174 tok by rep 2 in one process; fresh process per rep
here).
