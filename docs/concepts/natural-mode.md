# Natural mode

Some sites treat a headless browser differently from one with a window. `--natural` makes a headless session look like the same Chrome with a window.

<!-- run -->
```console
$ navigera -s shop start --natural
{"session":"shop"}
$ navigera -s shop eval "() => navigator.userAgent"
Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36
$ navigera -s shop eval "() => [screen.width, screen.height]"
[1920,1080]
```

`NAVIGERA_NATURAL=1` does it for every session.

## What changes

| What a page sees | Headless | With `--natural` |
|---|---|---|
| Browser name, on the page, in workers and in every request | `HeadlessChrome` | `Chrome` |
| Screen size | 800 x 600 | 1920 x 1080 |

Two more things are true in every session, natural or not: `navigator.webdriver` is `false`, and navigera never starts Chrome with `--enable-automation`.

## It needs the full Chrome

chrome-headless-shell is a different program, and a page can tell. If that is the browser you named, `start --natural` stops and says so. `navigera install-browser chrome` downloads the full one.

## What it doesn't do

Natural mode shows the browser as it is. It doesn't solve CAPTCHAs, and it doesn't make up a graphics card, fonts or a fingerprint: on a server without a graphics card, a page can still see that.

For a CAPTCHA or a code only you can enter, [bring the browser to your screen](../guides/sign-in.md#let-a-person-sign-in) with `show`.
