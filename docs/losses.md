# Where navigera is not ahead

Numbers: [bench run 46123280668](https://github.com/andrey-usa/navigera/actions/runs/46123280668).

Each measure of the benchmarks on which another tool beat navigera in this
run by more than 2%, from its publish.json: navigera on Chrome against every
other driver on the same Chrome, navigera on chrome-headless-shell against
go-rod on it, navigera against every other agent tool, and each op
against the tools on the same browser (Chrome, or Firefox for navigera
Firefox). Closer
than 2% is a tie. Driver CPU is left out: the kernel counts it in 10 ms
ticks, so every native driver ties.

- Warm eval: go-rod 0.116.2 (Go) 0.33 ms, navigera 0.37 ms.
- Browser memory: puppeteer-core 25.19.0 (Node) 333 MB, navigera 358 MB.
- Warm eval on chrome-headless-shell: go-rod 0.116.2 (Go, chrome-headless-shell) 0.28 ms, navigera 0.29 ms.
- Click per call: agent-browser 0.45.0 6.4 ms, navigera 7.0 ms.
- Click-submit per call: agent-browser 0.45.0 5.0 ms, navigera 5.4 ms.
- Goto per call on Firefox: Vibium Firefox API 28.3 ms, navigera Firefox 41.7 ms.
- Read-text per call on Firefox: Puppeteer Firefox BiDi API 0.8 ms, navigera Firefox 1.5 ms.
- Snapshot per call on Firefox: Vibium Firefox API 10.4 ms, navigera Firefox 11.9 ms.
- Screenshot-720 per call on Firefox (mean): Puppeteer Firefox BiDi API 13.6 ms (48 KB PNG), navigera Firefox 13.9 ms (48 KB PNG).
