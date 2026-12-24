# Real tasks with an AI model

Can an AI model finish real work with each tool? Here one model gets the same seven tasks in a small web shop, eight times with each tool. Every tool comes with the skill its own makers publish.

<!-- bars -->
| Tool | Solved | Model turns | Tokens | Time |
|---|---:|---:|---:|---:|
| navigera | 56 of 56 | 9 | 30,797 | 21 s |
| agent-browser 0.45.1 | 55 of 56 | 16.5 | 135,243 | 23 s |
| playwright-cli 0.1.27 | 56 of 56 | 13 | 102,992 | 35 s |

Turns, tokens and time are medians over the 56 tasks, from [run 51189648624](https://github.com/andrey-usa/navigera/actions/runs/51189648624) of 2026-12-22. The model is DeepSeek-V4.1-Flash, and navigera is the version just before 0.21.0.

## Task by task

The model's turns and the time, both medians:

| Task | navigera | agent-browser | playwright-cli |
|---|---:|---:|---:|
| Find a product's price and stock | 5 turns, 13 s | 14 turns, 16 s | 10 turns, 40 s |
| Buy two products with a coupon | 18 turns, 35 s | 27 turns, 78 s | 24 turns, 88 s |
| Sign in and look up an order | 9 turns, 15 s | 14 turns, 20 s | 14 turns, 34 s |
| Find an answer in the shop's docs | 6 turns, 10 s | 12 turns, 11 s | 10 turns, 20 s |
| Open a support ticket | 7 turns, 11 s | 16 turns, 23 s | 12 turns, 24 s |
| Change four settings and leave the rest | 10 turns, 27 s | 18 turns, 24 s | 12 turns, 37 s |
| Set up a webhook through the shop's API | 12 turns, 20 s | 17 turns, 21 s | 16 turns, 38 s |

agent-browser was faster on the settings. The one task that failed was a support ticket: the model used up its turns there.

## How a task is judged

The shop keeps a record of what happened: the order, the ticket, the saved settings. A task is solved when that record is right and the model's answer is too. What the model says about its own work doesn't count.

The model, the instructions, the browser and the shop are the same for every tool. When the model's provider fails, the run is left out and marked, not counted against the tool.

## Without a shell, and with MCP servers

A second test gives the model one function that runs the tool, and nothing else. MCP servers can take part in this one. There are four tasks: a search, an order form, a price table, and a catalog that loads page by page. Each tool does each of them 12 times.

<!-- bars -->
| Tool | Solved | Model turns | Tokens | Cost of all 48 |
|---|---:|---:|---:|---:|
| navigera with `batch` | 48 of 48 | 5 | 5,302 | $0.032 |
| navigera | 48 of 48 | 6.5 | 7,668 | $0.030 |
| agent-browser 0.44.0 | 48 of 48 | 7.5 | 8,034 | $0.033 |
| playwright-cli 0.1.25 | 48 of 48 | 7.5 | 10,262 | $0.035 |
| Playwright MCP 0.0.86 | 48 of 48 | 8.5 | 15,290 | $0.046 |
| Chrome DevTools MCP 1.14.0 | 48 of 48 | 10 | 14,852 | $0.047 |

Turns and tokens are medians, from [run 45687455711](https://github.com/andrey-usa/navigera/actions/runs/45687455711) of 2026-11-25. The cost is an estimate from the provider's list prices, not a bill.

navigera didn't gain everywhere. On the catalog, `batch` cost more tokens than it saved: 16,000 with it, 12,900 without, and one session read 76,200. Without `batch`, navigera and agent-browser are close: the difference is smaller than the spread between one tool's own sessions.

## Run it yourself

The tasks, the shop and the checks are in the repository: [the first test](../bench/agent-eval/README.md) and [the second](../bench/llm/README.md). You need a key for a model.
