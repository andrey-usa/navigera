# Releasing

For maintainers: how a version of navigera goes out.

1. Actions → gate → Run workflow on the candidate branch: the same probes
   (snapshots of large and div-heavy pages, scoped snapshots, waits around
   long polls, beacons and clicks that fetch, a covered click, a big select)
   on the last release and the candidate, one runner; it fails when the
   candidate is more than 25% (and 20 ms) slower on any of them. Both are
   the static musl build a release ships. Locally:
   `cargo build --release --target x86_64-unknown-linux-musl`, then
   `python3 bench/gate/gate.py --base <old navigera> --candidate target/x86_64-unknown-linux-musl/release/navigera`.
   Then Actions → webdriver → Run workflow with `base` set to the last
   release tag: it times Firefox, chromedriver (classic and BiDi) and the
   text search against that release on one runner
   (`bench/gate/engines.py`; it reports, it does not fail). A CHANGELOG
   entry that gives a number cites the run that measured it, this one or a
   bench run.
2. Bump `version` in `Cargo.toml` and in `skills/.claude-plugin/plugin.json`
   (the Claude Code plugin; `tests/plugin.rs` fails until they match), and add a
   `CHANGELOG.md` entry on `master`,
   with a "Behaviour changes" section for what a script or an agent relying
   on the old output or timing should know.
3. Run the examples on the pages about other browsers, with Lightpanda, Moli
   and Obscura installed (CI has none of them where it runs the examples), and
   change the release those pages name if a browser has a newer one:
   `python3 docs-site/examples.py --binary target/release/navigera docs/concepts`.
4. Actions → release → Run workflow with that version. The run checks the
   version, builds every target, tags `v<version>`, creates the GitHub release
   and publishes to each registry that is switched on (see below).

Registries are switched on per repository with Actions variables, once the
account and trusted publisher exist:

| variable | publishes to | trusted publisher to configure |
|---|---|---|
| `PUBLISH_CRATES=true` | crates.io | crate `navigera`, workflow `release.yml` |
| `PUBLISH_NPM=true` | npm (`navigera` + one package per platform) | each package, workflow `release.yml` |
| `PUBLISH_PYPI=true` | PyPI (platform wheels) | project `navigera`, workflow `release.yml`, environment `release` |
| `HOMEBREW_TAP=owner/homebrew-tap` | Homebrew formula | secret `TAP_TOKEN` with write access to the tap |
| `SCOOP_BUCKET=owner/scoop-bucket` | Scoop manifest | the same `TAP_TOKEN` |

Re-running the workflow for a version that already exists rebuilds its files
and publishes it to any registry that doesn't have it yet.

## Update the benchmark pages

Every number on them comes from one run, never typed by hand:

```sh
python3 bench/ladder/fetch_publish.py <run id> /tmp/publish.json
python3 bench/ladder/gen_readme.py /tmp/publish.json
python3 docs-site/build.py --write --mdbook <path to mdbook>
```

The run has to be a full one: Actions → bench → Run workflow with its default
settings, or the weekly run. `gen_readme.py` writes the README's Benchmarks
section, `docs/benchmarks.md`, `docs/operations.md`, `docs/losses.md`, and the
one sentence of figures on the Lightpanda and Moli pages. To change what the
pages say, edit the script. `docs/agent-eval.md` is written by hand, with the
number of the run behind each table.

## When a test fails on one Chrome version

Actions → chrome-bisect runs one test many times against the Chrome milestone
you name, under several settings, and shows the results as one table. A branch
where the workflow can't be started by hand runs it by committing
`.github/bisect.env`. The comments in `chrome-bisect.yml` name every line of
that file; don't merge it.

## Glama

Glama ([glama.ai/mcp/servers/andrey-usa/navigera](https://glama.ai/mcp/servers/andrey-usa/navigera))
builds its own image of `navigera mcp` from what is already published, and
needs two files in this repository, used by nothing else:

| file | what Glama does with it |
|---|---|
| `glama.json` (repository root, where Glama looks) | names the maintainers, for the listing |
| `packaging/glama/build.sh` | its build steps: the system libraries Chrome links against, `uv tool install navigera==<version>` from PyPI, `navigera install-browser chrome-headless-shell`, a check that the browser's libraries load, and one page read through `navigera mcp` with no browser variable set, so a missing library or a server that needs a setting fails the build instead of the first call |

Neither goes into a release: the crate is an allowlist (`include` in
`Cargo.toml`, checked by the "Glama files stay out of the packages" step in
`ci.yml`), and npm, PyPI, Homebrew, Scoop and the archives carry the binary
alone. Glama's admin form holds the rest: the build step is
`sh packaging/glama/build.sh`, run in Glama's copy of this repository (the
build's working directory), the command is
`["mcp-proxy", "--", "/root/.local/bin/navigera", "mcp"]` (Glama's proxy in
front of navigera's stdio server), and it offers users **no settings**:
the environment-variable schema in that form is empty. The server finds the
browser the build installed by itself, and needs no key. A field left there
(a browser path, a key) is asked of everyone who tries the server, and a
wrong browser path breaks it.

A navigera release is a Glama release under the same number: auto-release
names it after the tag without the `v` (`v0.8.0` is `0.8.0`). Glama builds
from its copy of the repository, not from the tag, and `build.sh` takes the
version from that copy's `Cargo.toml`. So after the release merge reaches
`master`, sync Glama's copy (the link next to its head commit) before the
build. A stale copy fails the build, or builds the version before. After it,
check the listing in Glama's "try it": it asks for no settings, `tools/list` gives the 13 default tools, and
`browser_navigate` to https://example.com followed by `browser_snapshot`
returns the page's tree. Glama can't rebuild a version it has released, so a
fix to Glama's image alone would need a number of its own. Wait for the next
navigera release instead: a Glama-only number reads like a navigera release
that doesn't exist.
