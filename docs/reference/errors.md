# Errors

What navigera's error messages mean, and what to do about each. Search this page for the words you see.

An error starts with `error:` and ends the command with exit code 1. Most of them already say what to try:

<!-- run -->
<!-- run: navigera -s shop start -->
<!-- run: navigera -s shop goto localhost:3000/shop -->
```console
$ navigera -s shop click --text "Buy now" --timeout-ms 500
error: click text "Buy now": no element with text "Buy now" within 500 ms (run `ax` to see the page and act on a ref from it)
```

## Finding an element

| Message | What to do |
|---|---|
| `no element has that ref now` | The element is gone, or the page changed too much to find it. Run `ax` and use the new number |
| `no element matches selector …`, `no element with text …` | Run `ax` to see what is really there. If it comes later, wait longer: `--timeout-ms 15000` |
| `the element is …, not a <select> …` | It's a dropdown the page made itself. `click` it, run `ax`, then click the option |

## Using an element

| Message | What to do |
|---|---|
| `the element is covered by …` | Something is in front of it. The message names it, with its buttons. [More on this](../concepts/clicks-and-waits.md#something-covers-the-element) |
| `the element is disabled …` | The page wants something else first, often a field you haven't filled in |
| `it has no box on screen …` | It's hidden. Open the menu or the section it is in |
| `the element is not an <input type=file> …` | A button often only opens the file picker. Name the field behind it: `upload --selector "input[type=file]" --file <path>` |
| `the field is …; a user can't type into it` | It's read-only or disabled. A button or another field may turn it on |

## Opening a page and waiting

| Message | What to do |
|---|---|
| `net::ERR_CONNECTION_REFUSED` | Nothing answers there. Check that your server runs, and on which port |
| `no answer from the site within … ms` | The server took the connection and sent nothing. It may be stuck, or able to serve only one connection at a time: Chrome opens a spare one |
| `… has not answered in the … s since it was asked for` | A click sent the tab to a page whose server sends nothing yet. `wait --text` waits for that page, `goto` opens another |
| `the page does not answer: a script of its own may keep it busy` | A script on the page takes long, or never ends. Wait for it, or end it with `cdp Runtime.terminateExecution` |
| `… did not open, so the tab shows the browser's own error page: …` | The page that the tab went to never came. The reason stands behind it |
| `the page stopped coming halfway …` | The server closed the connection too early. Read what the tab shows, or `goto` the page again. Chrome sometimes drops the end of what came, or all of it |
| `the site answered without a page …` | The answer was a download, or empty, so the tab stays on its page. `network` lists the answer |
| `net::ERR_NAME_NOT_RESOLVED` | The name is wrong, or there's no network |
| `net::ERR_CERT_AUTHORITY_INVALID` | The browser doesn't trust the site's certificate, for example a self-signed one. For your own test server, start the session with `NAVIGERA_EXTRA_FLAGS=--ignore-certificate-errors` |
| `the site asks for a name and password` | It's behind basic auth. Give it a login: `set credentials <user> <password> <site>`. In a note, only the request that it names went without |
| `… asks for a name and password, and the browser waits for a person …` | This server never asks the same way twice, so Chrome couldn't be told to go on without a login. Give it one, or `goto` the page again: it opens without that part |
| `the site refused the name and password given` | Check both. In an address, write `/` as `%2F`, `?` as `%3F` and `#` as `%23` |
| `refused by --allow-domains …` | The site isn't on [the session's list](../guides/allow-domains.md) |
| `net::ERR_TUNNEL_CONNECTION_FAILED`, `the proxy … refused the tunnel to …` | Your network's proxy doesn't let you through to that site |
| `net::ERR_PROXY_CONNECTION_FAILED` | The proxy that `https_proxy` or `http_proxy` names doesn't answer. Check the address |
| `the proxy asks for a name and password` | Put them in [the proxy's address](flags.md#browsers), then start the session again |
| `timed out after … waiting for …` | The page is slow, or never finishes. Try `goto <url> --wait domcontentloaded`, then `wait --text` |
| `… not seen within …`, `… still there after …` | A `wait` ran out of time. Look at the page with `ax`, or give it longer with `--timeout-ms` |

## Sessions and browsers

| Message | What to do |
|---|---|
| `no navigera session at …` | It ended, or you haven't started it. Run `start`. The last lines of its log, below the message, say why it stopped |
| `session … is already running the … engine …` | Quit that session first, or use another name |
| `… binary not found …` | Run `navigera install-browser`, or name your browser with `--chromium <path>` |
| `browser launch failed …` | The browser didn't start. Its own message is at the end |
| `no running browser serves remote debugging …` | Turn it on in Chrome: [work in your running browser](../guides/your-browser.md#work-in-your-running-browser) |
| `the lightpanda engine has no …` | [Lightpanda](../concepts/lightpanda.md) leaves this out. Use Chrome for this step |

## Over MCP

| Message | What to do |
|---|---|
| `… is outside the working directory …` | The tools can only use files in the folder your app has open. [Why, and how to change it](../agents/mcp.md#what-it-cant-touch) |
| `local files are not opened over MCP …` | The same, for `file:` pages. Serve the file from a local web server |

## Still stuck?

[Open an issue](https://github.com/andrey-usa/navigera/issues) with the command, its output, and what `navigera --version` says. A [log of the browser's start](../concepts/internals.md#switches-for-debugging) helps when it doesn't start.
