# Install navigera

## Check that it works

Open a page with it:

<!-- run -->
```console
$ navigera goto https://navigera.dev/practice/
{"title":"Practice shop"}
```

That started your browser without a window, opened the page, read its title and closed again. If navigera finds no browser, it says so. [Get one](#servers-and-ci) with a single command.

Next: [your first session](tutorial.md), about five minutes long.

## Where it runs

| System | Processor |
|---|---|
| Linux, any distribution | x86-64 and Arm64 |
| macOS | Apple silicon and Intel |
| Windows | x86-64. Windows on Arm runs the same program |

navigera is one file. The install script puts it in `~/.local/bin`, or in `%LOCALAPPDATA%\navigera\bin` on Windows, after checking it against the checksum published with the release. Two variables change that:

| Variable | What it sets |
|---|---|
| `NAVIGERA_INSTALL_DIR` | Another folder |
| `NAVIGERA_VERSION` | A certain version, such as `v0.21.0` |

## Servers and CI

A server often has no browser. This downloads the one Google builds for headless work:

```sh
navigera install-browser
```

Sessions without a window use it from then on. The machines of GitHub Actions have Chrome already, so a workflow there can skip this. [Supported browsers](concepts/browsers.md) lists the others, and says which one navigera picks.

## Update or remove

| Installed with | Update | Remove |
|---|---|---|
| Install script | Run it again | Delete the file |
| npm | `npm install -g navigera@latest` | `npm uninstall -g navigera` |
| pip | `pip install -U navigera` | `pip uninstall navigera` |
| uv | `uv tool upgrade navigera` | `uv tool uninstall navigera` |
| Cargo | `cargo install --locked navigera` | `cargo uninstall navigera` |
| Homebrew | `brew upgrade navigera` | `brew uninstall navigera` |
| Scoop | `scoop update navigera` | `scoop uninstall navigera` |

After an update, run `navigera install-skill` again, so that your agent's guide matches the new version.

`navigera install-browser --where` prints the folder with the downloaded browsers. Delete it to remove them too.
