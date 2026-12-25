# Firefox and Safari

Drive Firefox or Safari with the commands you use on Chrome, to see your site the way their users do.

> [!NOTE]
> navigera's support for both is experimental. The everyday commands work, and [the table below](#what-works-where) shows which ones need Chrome.

## Firefox

```sh
navigera -s ff start --engine firefox
navigera -s ff goto localhost:3000/shop
navigera -s ff ax
```

To work in a Firefox that is already open, start that Firefox with `firefox --remote-debugging-port` and attach to it:

```sh
navigera -s ff start --attach firefox
```

navigera opens a window of its own there. It doesn't list or read your tabs, and its own close when the session ends. Firefox accepts one such connection at a time.

If navigera doesn't find that Firefox, give it the port: `start --engine firefox --attach 9222`.

## Safari

Safari works on macOS, through the driver Apple ships with it. Turn that driver on once:

```sh
safaridriver --enable
navigera -s web start --engine safari
```

`--engine safari-preview` uses Safari Technology Preview.

> [!IMPORTANT]
> Apple's driver always shows a window, runs one session per Mac, and blocks your own mouse and keyboard while it works.

## Any WebDriver server

`--webdriver` drives the browser behind any WebDriver server: geckodriver, chromedriver, msedgedriver, a Selenium Grid, or `safaridriver` on another Mac.

```sh
navigera -s grid start --webdriver http://localhost:4444
```

| Option | What it does |
|---|---|
| `--capabilities <json>` | Asks the server for a certain browser or device. For Safari in the iOS Simulator: `{"platformName":"iOS","safari:useSimulator":true}` |
| `--bidi` | Uses the server's newer protocol, WebDriver BiDi, which makes more commands work |
| `NAVIGERA_WEBDRIVER` | Holds the address, when it has a key in it that shouldn't be on the command line |

## What works where

WebDriver has two versions, and a browser's commands depend on which one it speaks. Firefox speaks the newer one, BiDi. Safari speaks the older one.

| Commands | Firefox, or `--bidi` | Safari, or no `--bidi` |
|---|---|---|
| Open, read, click, type, fill in forms, wait | yes | yes |
| Tabs, dialogs, cookies, storage, console, screenshots | yes | yes |
| `upload`, `drag`, `mouse`, `set viewport` | yes | yes |
| `network`, `route`, `init-script`, `downloads`, `screencast` | yes | no |
| `set` for language, time zone, dark mode, location, offline, device | yes | no |
| `passkey`, `cdp`, `route --modify`, slow network or CPU | no | no |

A command that can't work says so, and names the flag or the browser you need.

## Good to know

- `network` starts to record at the first `network` command. Run it once before you load the page you want to look at.
- `set device` sets the screen size, the pixel ratio and the user agent, but no touch.
- `pdf` works on Firefox. Safari's driver has no print command.
- `set geo` lets each site the tab visits read the location, until `set geo off`.

CI runs one shared scenario on Firefox (Linux, macOS and Windows), Safari (macOS) and chromedriver.
