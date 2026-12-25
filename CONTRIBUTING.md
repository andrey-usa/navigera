# Contributing

Bug reports and pull requests are welcome. For anything larger than a fix, open an issue first, so we can agree on the approach before you write the code.

## Build and test

You need Rust, Python 3 and a Chrome or Chromium.

```sh
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The tests drive a real browser. Without one they are skipped, except in CI. If you have none, `navigera install-browser` gets one.

## Try your change by hand

The demo shop that these docs use is in the repository. Start it, and drive it with your build:

```sh
python3 bench/site/server.py --port 3000
target/debug/navigera -s dev start
target/debug/navigera -s dev goto localhost:3000/shop
target/debug/navigera -s dev ax
```

[Source layout](docs/layout.md) says where each part of the code is.

## Before you use a new DevTools command

Check that the oldest Chrome we support knows it. This writes down what a browser offers:

```sh
bash tools/protocol_dump.sh <chrome> protocol.json
```

## Change the docs

Every page of [navigera.dev](https://navigera.dev/) comes from a file in this repository: `docs/`, the README, the changelog. `docs-site/site.toml` says which page is made from what. When you add or change an option, change its page in `docs/reference/` and the skill in `skills/navigera/` too.

```sh
# Run the commands on a page, and compare what they print
python3 docs-site/examples.py --binary target/release/navigera docs/guides/mock.md
# Check that every command and option is in the reference
python3 docs-site/examples.py --binary target/release/navigera --reference
# Build the site, and check its links and how it reads
python3 docs-site/build.py --write --mdbook mdbook
```

In a page, write `?` under a command, and `examples.py --write` puts in what the command prints.

The docs link to no commercial service, not even as an example. Say what works with any of them.

## Change something for speed

GitHub's machines differ from run to run by more than most changes gain. So compare two builds inside one run: `baseline_ref` builds a second navigera and measures it beside yours.

```sh
gh workflow run bench.yml --ref my-branch -f reps=3 \
    -f only=nv-serve,nv-baseline,gorod -f scenarios=eval,cold -f baseline_ref=master
```

The rules for every number we publish:

- It names the run it came from. The tables are written by `bench/ladder/gen_readme.py`, never by hand.
- navigera is measured as it is released: the static Linux build.
- The tools take turns within a run, and the run keeps every result, not only the best.
- CPU and memory are the tool's own. The browser's memory covers all of its processes.
- Tools are compared on the same browser. No page sets one browser against another.

## What runs in CI

| Workflow | When | What it does |
|---|---|---|
| `ci.yml` | Every push, and weekly | Tests on Linux, macOS and Windows, with several versions of Chrome. It also runs every example in the docs |
| `docs.yml` | Every push | Builds this site and checks it |
| `agent-check.yml` | Every push, and nightly | A real agent buys something in the demo shop |
| `agent-eval.yml` | Weekly | Agents do whole tasks with navigera and with other tools |
| `bench.yml` | By hand | The benchmarks |
| `gate.yml` | By hand | Compares a build with the last release, before a new one |

A run reports what you need as annotations, so you can read it without the full log:

```sh
gh api repos/andrey-usa/navigera/check-runs/<job-id>/annotations -q '.[] | "[\(.title)] \(.message)"'
```

On Windows three things differ: DevTools runs over a WebSocket, a session is a local port with a token, and Chrome runs in a job object that closes it with navigera. The `windows` job runs every test there.

## Build without the network

For a machine that reaches GitHub but not crates.io, the dependencies are in a git ref:

```sh
git fetch origin refs/cache/vendor:refs/cache/vendor
mkdir -p ../nv-vendor && git archive refs/cache/vendor | tar -x -C ../nv-vendor
mkdir -p ~/.cargo && printf '[source.crates-io]\nreplace-with = "v"\n[source.v]\ndirectory = "%s"\n' \
    "$(cd ../nv-vendor && pwd)/vendor" >> ~/.cargo/config.toml
cargo test --offline
```

Maintainers: how a version goes out is in [Releasing](docs/releasing.md).
