# Supported browsers

navigera drives Chrome by default. You can start a session on another browser with one flag, and the commands stay the same.

| Browser | Good for | Start it with |
|---|---|---|
| Chrome | Everything: tests, screenshots, video, signed-in work | nothing, it's the default |
| [chrome-headless-shell](#chrome-for-servers-and-ci) | Servers and CI: Chrome's own build without a window | `navigera install-browser` once |
| Chromium, Edge, Brave | The same work as Chrome | `--chromium <path>` |
| [Lightpanda](lightpanda.md) | Reading many pages with little memory | `--engine lightpanda` |
| [Moli](obscura-moli.md) | Tabs and screenshots without a window | `--engine moli` |
| [Firefox](webdriver.md) | Seeing your site as Firefox users do | `--engine firefox` |
| [Safari](webdriver.md#safari) | Seeing your site as Safari users do, on macOS | `--engine safari` |
| [Electron apps](electron.md) | Desktop apps built with Electron | `--electron <app>` |

> [!NOTE]
> Support for Lightpanda, Moli, Firefox and Safari is experimental: the everyday commands work, and each browser's page says what differs. "Experimental" describes navigera's part, not the browser.

## Which Chrome it picks

navigera takes the first one it finds:

1. the browser you name with `--chromium <path>`, `NAVIGERA_CHROMIUM` or `CHROME_BIN`;
2. for a headless session, the chrome-headless-shell that `navigera install-browser` downloaded;
3. the Chrome, Chromium or Edge on your system;
4. the full Chrome that `navigera install-browser chrome` downloaded.

`status` shows which one a session is using:

<!-- run -->
<!-- run: navigera -s work start -->
```console
$ navigera -s work --pretty status
{
  "attached": false,
  "browser": "shared (1 session)",
  "endpoint": "shared browser /home/you/run/navigera/browser-ded4f76a925aaa8f.sock",
  "engine": "chrome",
  "executable": "/usr/bin/google-chrome",
  "server": {
    "idle_s": 0,
    "parent": null,
    "pid": 16435,
    "started_at": 1798146945
  },
  "title": "",
  "url": "about:blank",
  "version": "0.21.0"
}
```

## Chrome for servers and CI

A server often has no browser at all. This downloads chrome-headless-shell, the build Google makes for headless work:

```sh
navigera install-browser
```

The download comes from Google's [Chrome for Testing](https://googlechromelabs.github.io/chrome-for-testing/), and every file is checked against its checksum. Run the command again to get a newer version.

| Option | What you get |
|---|---|
| `chrome` | The full Chrome in place of chrome-headless-shell |
| `--channel beta` | Another channel: `stable`, `beta`, `dev` or `canary` |
| `--where` | The folder the browsers are kept in, without a download |

Chrome for Testing has no build for Linux on ARM. There, install Chromium from your distribution.

> [!TIP]
> Chrome needs a sandbox that some containers can't give it. navigera notices, starts Chrome without the sandbox and warns you once. `NAVIGERA_NO_SANDBOX=1` does the same without the warning.

## What CI tests

Every push, and once a week, the full test suite runs on:

- the current Chrome Stable and the three versions before it;
- chrome-headless-shell;
- Chrome Beta, as an early warning;
- the Chrome that comes with GitHub's Linux, macOS and Windows machines.

Lightpanda and Moli run their own tests on their newest stable release. Firefox, Safari and chromedriver run one shared scenario.

CI also records every DevTools command navigera sends and checks it against the protocol that browser publishes. A command that is unknown or deprecated fails the build.
