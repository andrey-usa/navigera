# Where navigera is not ahead

Numbers: [bench run 46640916395](https://github.com/andrey-usa/navigera/actions/runs/46640916395).

Each measure of the benchmarks on which another tool beat navigera in this
run by more than 2%, from its publish.json: navigera on Chrome against every
other driver on the same Chrome, navigera on chrome-headless-shell against
go-rod on it, navigera against every other agent tool, and each op
against the tools on the same browser (Chrome, or Firefox for navigera
Firefox; a Firefox tool against navigera on that tool's own Firefox build
when the run has navigera on it). Closer
than 2% is a tie. Driver CPU is left out: the kernel counts it in 10 ms
ticks, so every native driver ties.

- Warm eval: go-rod 0.116.2 (Go) 0.18 ms, navigera 0.29 ms.
- Warm eval on chrome-headless-shell: go-rod 0.116.2 (Go, chrome-headless-shell) 0.13 ms, navigera 0.20 ms.
- Goto per call on Firefox: WebdriverIO Firefox BiDi API 27.1 ms, navigera Firefox 38.4 ms.
- Read-text per call on Firefox: Playwright Firefox Bun API 0.9 ms, navigera Firefox 1.4 ms.
- Read-text per call on Firefox: Vibium Firefox API 1.2 ms, navigera Firefox (Vibium build) 1.5 ms.
- Snapshot per call on Firefox: Vibium Firefox API 9.2 ms, navigera Firefox (Vibium build) 13.0 ms.
- Snapshot-first per call on Firefox: Vibium Firefox API 12.1 ms, navigera Firefox (Vibium build) 23.5 ms.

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
