# Source layout

Where to find each part of navigera in [the repository](https://github.com/andrey-usa/navigera).

## The program

| Where | What it does |
|---|---|
| `src/protocol.rs` | Reads the command line and runs each command. Its `OPS` table is what `--help` prints |
| `src/browser.rs` | Finds and starts the browser, and keeps its tabs |
| `src/session.rs` | Keeps a session running between commands |
| `src/cdp/` | Talks to Chrome: the connection, the page, the outline, dialogs and downloads |
| `src/cdp/attach.rs` | Connects to your own browser, and keeps `--profile` browsers |
| `src/wd/` | Talks to Firefox, Safari and other WebDriver servers |
| `src/mcp.rs` | The MCP server |
| `skills/navigera/` | The guide for agents. It's built into the program: `navigera skill` |
| `vendor/axe-core/` | The accessibility checks behind `a11y`: axe-core 4.14.0 by Deque Systems, unchanged, with its licenses |

## Tests and measurements

| Where | What it does |
|---|---|
| `tests/` | Tests that drive a real browser |
| `bench/site/server.py` | Acme Supply, the demo shop in these docs. It has frames, web components, dialogs, sign-in and uploads |
| `bench/ladder/` | The [benchmarks](benchmarks.md): every tool on the same tasks |
| `bench/agent-eval/` | The [agent sessions](agent-eval.md) |
| `tools/` | Checks against the protocol each Chrome version publishes |

## The docs

| Where | What it does |
|---|---|
| `docs/` | These pages |
| `docs-site/site.toml` | Which pages the site has, and in what order |
| `docs-site/build.py` | Builds the site, and stops at a broken link or a page that is hard to read |
| `docs-site/examples.py` | Runs every command the pages show, and compares what it prints |
| `.github/workflows/` | What runs on GitHub: tests, benchmarks, this site, releases |
