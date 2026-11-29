# Where navigera is not ahead

Numbers: [bench run 46222912180](https://github.com/andrey-usa/navigera/actions/runs/46222912180).

Each measure of the benchmarks on which another tool beat navigera in this
run by more than 2%, from its publish.json: navigera on Chrome against every
other driver on the same Chrome, navigera on chrome-headless-shell against
go-rod on it, navigera against every other agent tool, and each op
against the tools on the same browser (Chrome, or Firefox for navigera
Firefox). Closer
than 2% is a tie. Driver CPU is left out: the kernel counts it in 10 ms
ticks, so every native driver ties.

- Warm eval: go-rod 0.116.2 (Go) 0.16 ms, navigera 0.27 ms.
- Warm eval on chrome-headless-shell: go-rod 0.116.2 (Go, chrome-headless-shell) 0.14 ms, navigera 0.17 ms.
- Screenshot-720 per call (mean): Chrome DevTools MCP 1.14.0 18.8 ms (49 KB PNG), navigera 19.3 ms (49 KB PNG).
- Form-batch per call: agent-browser 0.45.0 18.2 ms, navigera 19.6 ms.
- Goto per call on Firefox: Vibium Firefox API 21.5 ms, navigera Firefox 30.1 ms.
- Read-text per call on Firefox: Vibium Firefox API 1.0 ms, navigera Firefox 1.4 ms.
- Snapshot per call on Firefox: Vibium Firefox API 8.9 ms, navigera Firefox 10.5 ms.
- Screenshot-720 per call on Firefox (mean): Puppeteer Firefox BiDi API 10.4 ms (48 KB PNG), navigera Firefox 10.7 ms (48 KB PNG).
