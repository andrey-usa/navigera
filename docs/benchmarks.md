# Benchmark results

Here navigera and other tools do the same work, on the same machine and in the same browser. Every number comes from one public CI run: [run 51485704073](https://github.com/andrey-usa/navigera/actions/runs/51485704073), 2026-12-24.

| Measure | navigera | Best of the others |
|---|---|---|
| First page open, for an agent | **0.31 s** | agent-browser, 0.73 s |
| Each step after that | **25 ms** | Chrome DevTools MCP `--slim`, 26 ms |
| Memory with eight agents | 636 MB | **browser-use, 608 MB** |
| A session from your own program | **0.55 s** | go-rod, 0.70 s |
| One eval from your own program | 0.50 ms | **go-rod, 0.43 ms** |

Three more pages go further:

- [Time per call](operations.md): a click, a fill and a read, in every tool.
- [Where other tools do better](losses.md): every measure navigera didn't win.
- [Real tasks with an AI model](agent-eval.md): the turns and tokens a model needs.

## For AI agents

Each tool takes the same steps, one command or one MCP call at a time, as an agent would. It opens a list of 500 products, reads it, filters it, takes a screenshot, and opens a second page.

<!-- bars -->
| Tool | First page open | Each step after | Whole session | Page as text |
|---|---:|---:|---:|---:|
| navigera | 0.31 s | 25 ms | 0.60 s | 34 KB |
| agent-browser 0.45.0 | 0.73 s | 35 ms | 1.28 s | 44 KB |
| Chrome DevTools MCP 1.17.0 `--slim` | 0.92 s | 26 ms | 1.34 s | 13 KB |
| Playwright MCP 0.0.88 | 0.93 s | 375 ms | 5.17 s | 51 KB |
| Chrome DevTools MCP 1.17.0 | 1.07 s | 194 ms | 3.33 s | 34 KB |
| playwright-cli 0.1.27 | 1.28 s | 749 ms | 9.95 s | 51 KB |
| browser-use 1.0.12 | 1.30 s | 355 ms | 5.46 s | 64 KB |

The first column counts from nothing running, so the browser's start is in it. The last is the text an agent gets for the page of 500 products.

With [`batch`](reference/commands-sessions.md#batch), navigera takes the same steps in 6 calls instead of 14, in 0.58 s.

Some of these figures come from how a tool works:

- playwright-cli and Playwright MCP wait half a second after a click or an eval.
- Chrome DevTools MCP's `--slim` mode clicks and fills by script, without a real mouse or keyboard. It shows the agent the page's text, with nothing to click.
- browser-use connects to a Chrome that is already open. The benchmark starts one for it, and that start is in its first page.

## Several agents at once

Memory with several agents at work, each in its own session. It counts everything a tool starts: browsers, servers and helpers.

<!-- bars -->
| Tool | 1 agent | 4 agents | 8 agents | Each one more |
|---|---:|---:|---:|---:|
| browser-use 1.0.12 | 449 MB | 536 MB | 608 MB | 23 MB |
| navigera | 332 MB | 460 MB | 636 MB | 43 MB |
| navigera `--own-browser` | 332 MB | 699 MB | 1,146 MB | 116 MB |
| agent-browser 0.45.0 | 495 MB | 1,256 MB | 2,227 MB | 247 MB |
| playwright-cli 0.1.27 | 520 MB | 1,293 MB | 2,285 MB | 252 MB |
| Playwright MCP 0.0.88 | 521 MB | 1,294 MB | 2,292 MB | 253 MB |
| Chrome DevTools MCP 1.17.0 `--slim` | 529 MB | 1,316 MB | 2,338 MB | 258 MB |
| Chrome DevTools MCP 1.17.0 | 549 MB | 1,378 MB | 2,462 MB | 273 MB |

navigera's sessions share one browser, and each keeps its own cookies. The second session starts in 76 ms, because the browser is already running. browser-use's agents share one browser and one set of cookies. The other tools start a browser for every agent.

## From your own program

The same steps without an agent: a program drives Chrome through a library, or through [`navigera serve`](guides/programs.md).

<!-- bars -->
| Driver | Session | Cold start | One eval | Its own memory | Chrome's memory |
|---|---:|---:|---:|---:|---:|
| navigera | 0.55 s | 0.26 s | 0.50 ms | 8 MB | 343 MB |
| go-rod 0.116.2 (Go) | 0.70 s | 0.30 s | 0.43 ms | 12 MB | 393 MB |
| chromiumoxide 0.9.1 (Rust) | 0.77 s | 0.39 s | 0.83 ms | 9 MB | 452 MB |
| chromedp 0.24.0 (Go) | 0.92 s | 0.52 s | 0.54 ms | 8 MB | 439 MB |
| Puppeteer 26.3.0 (Node) | 0.94 s | 0.56 s | 0.67 ms | 81 MB | 371 MB |
| chromey 3.0.0 (Rust) | 0.97 s | 0.37 s | 0.89 ms | 21 MB | 456 MB |
| Playwright 1.66.1 (Bun) | 1.11 s | 0.65 s | 0.96 ms | 98 MB | 403 MB |
| Playwright 1.66.1 (Node) | 1.23 s | 0.76 s | 1.05 ms | 141 MB | 396 MB |

A cold start opens the browser, asks the page one thing, and closes the browser again. One eval asks the page for its title, 200 times in a row.

On chrome-headless-shell, Chrome's smaller build for servers, the session takes 0.32 s with navigera and 0.43 s with go-rod. A cold start takes 0.09 s and 0.11 s.

## On live sites

Two public sites, so the network is part of these times. GitHub's pages also change from one run to the next.

<!-- bars -->
| Driver | Open example.com | Browse GitHub |
|---|---:|---:|
| navigera | 0.34 s | 3.62 s |
| go-rod 0.116.2 (Go) | 0.39 s | 3.38 s |
| chromiumoxide 0.9.1 (Rust) | 0.46 s | 3.58 s |
| chromey 3.0.0 (Rust) | 0.48 s | 3.62 s |
| chromedp 0.24.0 (Go) | 0.61 s | 3.64 s |
| Puppeteer 26.3.0 (Node) | 0.64 s | 3.48 s |
| Playwright 1.66.1 (Bun) | 0.76 s | 3.92 s |
| Playwright 1.66.1 (Node) | 0.86 s | 4.06 s |

On GitHub, navigera's click waits until the new page has loaded. The others return at once and check the address until it changes, so they don't time exactly the same thing.

## How it's measured

The test pages are on the same machine, so the network plays no part. They never change: a list of 500 products, and a page with a table of 1,000 rows.

Every tool must bring back exactly the same data, or the run fails. The tools take turns, so a slow moment on the machine doesn't hit only one of them.

Each time is a median: of 3 sessions, 15 cold starts, 9 agent sessions, and 9 visits to a live site. Memory counts what several processes share once.

navigera is the Linux build you download. The agent tools are at their newest releases, with one exception: agent-browser 0.45.1 waits longer after every click and fill, so the faster 0.45.0 is measured.

The machine is one of GitHub's (`ubuntu-24.04`, AMD EPYC 7763 with 4 cores), with Chrome 158. Machines differ from run to run, so compare numbers within one run only.

## Run it yourself

The benchmark runs every Monday on GitHub ([its workflow](https://github.com/andrey-usa/navigera/blob/master/.github/workflows/bench.yml)). To run it on your own Linux machine, follow [its guide](https://github.com/andrey-usa/navigera/blob/master/bench/ladder/README.md#run-it).

It also times navigera in other browsers. Each browser is built for its own kind of work, so these pages compare tools, and never one browser with another.
