# Where other tools do better

navigera doesn't win everywhere. This is every measure in [run 51485704073](https://github.com/andrey-usa/navigera/actions/runs/51485704073) of 2026-12-24 where another tool was more than 2% better. A smaller difference is a tie.

## On Chrome

| Measure | Best | navigera |
|---|---|---|
| One eval from your own program | go-rod, 0.43 ms | 0.50 ms |
| Browsing GitHub, a live site | go-rod, 3.38 s | 3.62 s |
| Browsing GitHub, a live site, on chrome-headless-shell | go-rod, 3.00 s | 3.21 s |
| Memory with eight agents | browser-use, 608 MB | 636 MB |
| Click a button | agent-browser, 7.8 ms | 8.1 ms |
| Click after reading the page | agent-browser, 7.2 ms | 9.9 ms |
| Click another button after reading | agent-browser, 7.4 ms | 9.5 ms |

### Why

go-rod is a library inside your program. navigera is a program of its own, so each answer crosses from one process to another.

On GitHub, navigera's click waits until the new page has loaded. The others return at once and check the address until it changes.

browser-use's agents share one browser and one set of cookies. navigera's sessions share a browser too, but each keeps cookies of its own.

Once an agent has read a page, navigera's answer to a click says what the click changed there, so the agent needn't read the page again. That takes time: the form's button takes 9.9 ms after a read, and 6.2 ms without one.

## On Firefox

| Measure | Best | navigera |
|---|---|---|
| Open a page | WebdriverIO, 24.5 ms | 28.7 ms |
| Read one text | Playwright (Bun), 1.2 ms | 2.4 ms |
| Take a screenshot | Puppeteer, 16.1 ms | 16.9 ms |
| Open a page right after the start | Puppeteer, 40.0 ms | 81.8 ms |

## On Vibium's Firefox

| Measure | Best | navigera |
|---|---|---|
| Open a page | Vibium, 23.6 ms | 33.9 ms |
| Read one text | Vibium, 1.7 ms | 2.2 ms |
| Open a page right after the start | Vibium, 37.0 ms | 54.3 ms |
| First read of a new page | Vibium, 16.4 ms | 23.6 ms |
| Read the page again | Vibium, 13.9 ms | 17.8 ms |

### Why

The other tools here are libraries that stay open. navigera starts a new process for each command.

After opening a page, navigera also reads its address, title and status. Firefox answers slowly in its first seconds: that read takes 8.6 ms on the first pages and 1.5 ms later ([run 50551609620](https://github.com/andrey-usa/navigera/actions/runs/50551609620)).

navigera reads more of the page than Vibium does: texts, styles, positions and every attribute, to know what is hidden and what can be clicked. On the same Firefox that took 19.1 ms against 13.3 ([run 50119714535](https://github.com/andrey-usa/navigera/actions/runs/50119714535)).

## With an AI model

A model's turns and tokens are measured apart, with the cases where navigera came second: [Real tasks with an AI model](agent-eval.md).
