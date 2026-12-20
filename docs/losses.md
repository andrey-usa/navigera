# Where navigera is not ahead

Numbers: [bench run 50639590029](https://github.com/andrey-usa/navigera/actions/runs/50639590029).

Each measure of the benchmarks on which another tool beat navigera in this
run by more than 2%, from its publish.json: navigera on Chrome against every
other driver on the same Chrome, navigera on chrome-headless-shell against
go-rod on it, navigera against every other agent tool, and each op
against the tools on the same browser (Chrome, or Firefox for navigera
Firefox; a Firefox tool against navigera on that tool's own Firefox build
when the run has navigera on it). Closer
than 2% is a tie. Driver CPU is left out: the kernel counts it in 10 ms
ticks, so every native driver ties.

- Warm eval on chrome-headless-shell: go-rod 0.116.2 (Go, chrome-headless-shell) 0.16 ms, navigera 0.17 ms through `serve` from another process (its own round trip 0.13 ms).
- Screenshot-720 per call (mean): Chrome DevTools MCP 1.17.0 19.3 ms (48 KB PNG), navigera 21.5 ms (49 KB PNG).
- Click-after-read per call: agent-browser 0.45.0 6.5 ms, navigera 8.9 ms.
- Goto (first after launch) per call on Firefox: Playwright Firefox Node API 31.7 ms, navigera Firefox 42.7 ms.
- Read-text per call on Firefox: Puppeteer Firefox BiDi API 1.0 ms, navigera Firefox 1.4 ms.
- Screenshot-720 per call on Firefox (mean): Puppeteer Firefox BiDi API 12.4 ms (48 KB PNG), navigera Firefox 13.0 ms (47 KB PNG).
- Goto (first after launch) per call on Firefox: Vibium Firefox API 28.6 ms, navigera Firefox (Vibium build) 49.2 ms.
- Read-text per call on Firefox: Vibium Firefox API 1.1 ms, navigera Firefox (Vibium build) 1.4 ms.
- Snapshot per call on Firefox: Vibium Firefox API 11.0 ms, navigera Firefox (Vibium build) 12.6 ms.
- Snapshot-first per call on Firefox: Vibium Firefox API 11.8 ms, navigera Firefox (Vibium build) 18.8 ms.
- Snapshot-again per call on Firefox: Vibium Firefox API 9.8 ms, navigera Firefox (Vibium build) 12.5 ms.

Why a Firefox snapshot is slower: navigera's read of a Firefox page
takes in more than Vibium's `a11yTree`, which lists elements only: text
nodes, computed styles, boxes and every attribute, for the page's text,
what is hidden and what can be clicked. With one Firefox binary for
both (run [50119714535](https://github.com/andrey-usa/navigera/actions/runs/50119714535),
page_a), a fresh read took navigera 19.1 ms and Vibium's API 13.3 ms:
navigera's work in the page was about twice Vibium's (18.7 against 9.4
ms, profiled), and its 146 KB answer cost about 3.4 ms more outside the
page than an eval that returns a number. Since 0.20.0 a read of a page
unchanged since the last whole-page read prints that read again.

Why a Firefox goto right after launch is slower: navigera's goto answer
says what the page is once it has loaded (its url, title and document
status, read in one script call, then the tab list), and Firefox
answers that read slowly in its first seconds: 8.6 ms on the first
gotos of a session, 1.5 ms later (run [50551609620](https://github.com/andrey-usa/navigera/actions/runs/50551609620)).
How far behind those first gotos are depends on the runner's CPU:
15.1 ms behind Puppeteer's (median of the paired differences) on a
Xeon 6975P-C (run [50548776917](https://github.com/andrey-usa/navigera/actions/runs/50548776917)),
not resolved on an AMD EPYC 7763 (run [50550778343](https://github.com/andrey-usa/navigera/actions/runs/50550778343)).
From a session's 11th goto on, navigera's were 20 to 28 ms faster
than Puppeteer's in each of those runs. In this run, later in each round (`goto-later`), navigera Firefox took 14.8 ms and the fastest other Firefox tool, WebdriverIO Firefox BiDi API, 16.6 ms.
