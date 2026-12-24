# Releasing

For maintainers: how a version of navigera goes out.

## 1. Time it against the last release

On GitHub, open Actions → gate → Run workflow, on the branch you want to release. It runs the same steps with the last release and with your branch, on one machine. It fails when your branch is more than 25% and 20 ms slower at any of them. Pushes to `next` go through it too.

To run it on your computer:

```sh
cargo build --release --target x86_64-unknown-linux-musl
python3 bench/gate/gate.py --base <old navigera> \
  --candidate target/x86_64-unknown-linux-musl/release/navigera
```

Both have to be musl builds, as the releases are. A different build compares two allocators, not two versions.

Then run Actions → webdriver, with `base` set to the last release's tag. It times Firefox, chromedriver and the text search against that release. It reports and never fails.

## 2. Run the examples on other browsers

CI runs every example in the docs, except the ones on Lightpanda, Moli and Obscura. Install those three, then:

```sh
python3 docs-site/examples.py --binary target/release/navigera docs/concepts
```

If one of them has a newer release, change the version its page names.

## 3. Write down the version

1. Change `version` in `Cargo.toml` and in `skills/.claude-plugin/plugin.json`. A test fails until they match.
2. In `CHANGELOG.md`, on `master`, give the entries under "Unreleased" the version and the date. Say in one line what the release is about.
3. Under "Changed", tell what a script or an agent will notice, such as other output or other timing.

A speed in the changelog links to the run that measured it.

## 4. Release

Open Actions → release → Run workflow, on `master`, with that version. The run:

1. checks that the version is the one in `Cargo.toml`;
2. builds navigera for every system;
3. tags the commit and makes the GitHub release;
4. publishes to each registry that is switched on.

If a registry was down, run it again with the same version. It publishes to the ones that don't have it yet.

## Registries

A registry needs an account and, at most of them, a trusted publisher: the registry then accepts what this repository's `release.yml` sends, without a key. Once that is set up, a variable in the repository's Actions settings switches it on:

| Variable | Publishes to | Set up there |
|---|---|---|
| `PUBLISH_CRATES=true` | crates.io | crate `navigera` |
| `PUBLISH_NPM=true` | npm | `navigera`, and its package for each system |
| `PUBLISH_PYPI=true` | PyPI | project `navigera`, with the environment `release` |
| `PUBLISH_MCP_REGISTRY=true` | the MCP Registry, after npm | nothing: the run signs in as this repository |
| `HOMEBREW_TAP=owner/homebrew-tap` | Homebrew | a secret `TAP_TOKEN` that can write to the tap |
| `SCOOP_BUCKET=owner/scoop-bucket` | Scoop | the same secret, for the bucket |

## Update the benchmark pages

Every number on them comes from one run. Never type one in:

```sh
python3 bench/ladder/fetch_publish.py <run id> /tmp/publish.json
python3 bench/ladder/gen_readme.py /tmp/publish.json
python3 docs-site/build.py --write --mdbook <path to mdbook>
```

The run has to be a full one: the weekly one, or Actions → bench with its default settings. The second command writes:

- the README's Benchmarks section;
- `docs/benchmarks.md`, `docs/operations.md` and `docs/losses.md`;
- the sentence with figures on the Lightpanda page and on the Moli page.

To change what these say, edit `gen_readme.py`. Only `docs/agent-eval.md` is written by hand, with the run behind each table.

## When a test fails on one version of Chrome

Actions → chrome-bisect runs one test many times on the Chrome version you name, under several settings, and shows the results in one table.

GitHub offers the button only for workflows on the default branch. On another branch, commit a `.github/bisect.env` instead. The comments in `chrome-bisect.yml` explain its lines. Don't merge that file.

## Glama

[Glama](https://glama.ai/mcp/servers/andrey-usa/navigera) lists navigera's MCP server and runs it in an image of its own. Two files here are only for Glama. No package contains them, and CI checks that:

| File | What it's for |
|---|---|
| `glama.json` | Names the maintainers |
| `packaging/glama/build.sh` | Installs navigera from PyPI and a browser, then reads a page. A build with something missing fails there, not at a user's first call |

The rest is in the form on Glama's site:

- The build step is `sh packaging/glama/build.sh`.
- The command is `["mcp-proxy", "--", "/root/.local/bin/navigera", "mcp"]`.
- The list of settings stays empty. navigera finds the browser by itself and needs no key. A setting left there is asked of everyone who tries the server, and a wrong browser path breaks it.

After a release:

1. Sync Glama's copy of the repository, with the link beside its latest commit. The build takes the version from that copy, so an old copy builds the old version, or fails.
2. Let it build. The release gets navigera's number, without the `v`.
3. Open the listing and choose "try it". It asks for no settings, lists 13 tools, and reads `https://example.com` with `browser_navigate` and `browser_snapshot`.

Glama can't build one version twice. A fix to its image alone waits for navigera's next release: a number of its own would look like a navigera release that doesn't exist.
