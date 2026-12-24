# Install

## Platforms

Linux, macOS and Windows are supported. On Windows, the session socket is
a loopback TCP port; clients must present a random token from the session
file in your temp directory. CDP runs over a DevTools WebSocket, and
Chrome sits in a kill-on-close job object, so Chrome exits when navigera
does.

## Which browser navigera uses

navigera uses the first of these it finds:

1. the browser you name: `--chromium <path>`, `$NAVIGERA_CHROMIUM` or
   `$CHROME_BIN`;
2. for a headless session, a chrome-headless-shell that
   `navigera install-browser` downloaded;
3. the Chrome, Chromium or Edge installed on the system;
4. a full Chrome that `navigera install-browser chrome` downloaded.

For servers and CI there is
[chrome-headless-shell](https://developer.chrome.com/blog/chrome-headless-shell),
Chrome's own build without the browser UI:

```sh
# Download it from Google's Chrome for Testing. Headless sessions then use it.
navigera install-browser chrome-headless-shell
```

In the [benchmarks](benchmarks.md) `nv-serve` is navigera on Chrome and
`nv-shell` is navigera on chrome-headless-shell.
