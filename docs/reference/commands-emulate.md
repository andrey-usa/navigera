# Emulate and check

Commands that show you the page as someone else sees it, and measure how well it does.

## set

Changes what the page sees, in every tab of the session, until you turn it off.

<!-- run -->
<!-- run: navigera -s shop start -->
<!-- run: navigera -s shop goto localhost:3000/shop -->
```console
$ navigera -s shop set device "iPhone 15"
{"device":"iPhone 15","mobile":true,"scale":3.0,"viewport":[393,852]}
$ navigera -s shop set media dark
{"media":"dark"}
$ navigera -s shop set network fast-3g
{"down_kbps":1440.0,"latency_ms":562.5,"network":"fast-3g","up_kbps":675.0}
$ navigera -s shop set device off
{"device":"default"}
```

| Write | What the page gets |
|---|---|
| `set device <name>` | A phone's or tablet's screen, touch and user agent. A name it doesn't know prints the whole list |
| `set viewport <w> <h>` | A window of this size. `--scale <n>` sets the pixel ratio, `--mobile` adds touch |
| `set media dark` | Dark mode. Also `light`, `print`, `reduced-motion`, `forced-colors` |
| `set network fast-3g` | A slow connection. Also `slow-3g`, `4g`, or your own numbers: delay in ms, then kbit/s down and up |
| `set cpu 4` | A processor four times slower. `mid-tier` is 4, `low-end` is 6 |
| `set offline on` | No network |
| `set geo <lat> <lon>` | This place. `--accuracy <m>` sets how exact it is |
| `set locale de-DE` | This language and number format, also in what the page asks the server for |
| `set timezone Europe/Berlin` | This time zone |
| `set permissions grant camera` | A permission, with no question asked: `grant`, `deny` or `reset`. For geolocation, notifications, camera, microphone, clipboard and a few more |
| `set headers 'Name: value'` | An extra header on every request |
| `set ua <text>` | Another user agent |
| `set credentials <user> <password> <site>` | The login for [a site behind basic auth](../guides/sign-in.md#open-a-site-behind-basic-auth). Without a site, every site that asks gets it |
| `set network-quiet <ms>` | How long the network has to be quiet before `ax` reads the page (500) |

`set <name> off` turns one off.

A tab that a link or a script opens has them from its first request. In [your own browser](../guides/your-browser.md), a profile and [an Electron app](../concepts/electron.md) they can come after its first page. `reload` shows that page with them.

## clock

Puts the page's time in your hands. Test what happens at midnight, or after half an hour, without waiting for it.

```console
$ navigera -s shop clock install --time "2027-01-01T09:00:00" --paused
{"now":1798794000000,"paused":true,"time":"2027-01-01T09:00:00.000Z","timers":0}
$ navigera -s shop clock run-for 30m
{"fired":0,"now":1798795800000,"paused":true,"time":"2027-01-01T09:30:00.000Z","timers":0}
$ navigera -s shop eval "() => new Date().toISOString()"
2027-01-01T09:30:00.000Z
```

| Write | What it does |
|---|---|
| `clock install` | Takes over the page's date and timers. `--time <t>` is where it starts, `--paused` makes it stand still |
| `clock run-for 30m` | Moves on, and fires each timer that comes due on the way |
| `clock fast-forward 30m` | Jumps ahead, and fires each due timer once |
| `clock set <t>` | Changes the date and fires nothing |
| `clock pause-at <t>` | Runs to a time and stands still there |
| `clock resume` | Lets the time flow again |
| `clock uninstall` | Real time, for pages opened from now on |

A length is written `30s`, `5m`, `1h`, `2d` or `mm:ss`. `clock` alone shows the time and how many timers are waiting.

## init-script

Runs your JavaScript before the page's own, in every page the session opens.

```console
$ navigera -s shop init-script "window.showBetaCheckout = true"
{"init_scripts":1}
```

| Option | What it does |
|---|---|
| `--file <path.js>` | Reads the script from a file |
| `--clear` | Removes all of them |

`init-script` alone lists them.

## a11y

Checks the page for accessibility problems with [axe-core](https://github.com/dequelabs/axe-core), which is built in. The worst come first, each with refs of the elements, so you can go straight to them.

<!-- run: navigera -s shop eval "() => { document.querySelector('main').insertAdjacentHTML('beforeend', '<input id=qty><img src=/logo.png>') }" -->
```console
$ navigera -s shop --pretty a11y
{
  "axe": "4.14.0",
  "by_impact": {
    "critical": 2,
    "serious": 12
  },
  "rules": [
    {
      "count": 1,
      "help": "Images must have alternative text",
      "impact": "critical",
      "nodes": [
        {
          "html": "<img src=\"/logo.png\">",
          "ref": …,
          "selector": "img"
        }
      ],
      "rule": "image-alt"
    },
…
```

It checks WCAG 2.0 to 2.2, levels A and AA.

| Option | What it does |
|---|---|
| `--selector <css>` | Checks one part of the page |
| `--ignore <rules>` | Leaves rules out: `--ignore color-contrast,region` |
| `--tags <list>` | Other rule sets, such as `best-practice` |

It looks inside the page's own frames, but not inside frames from other sites.

## vitals

Prints the page's Web Vitals as the browser measured them: how fast it showed something, how much it jumped around, how quickly it answered a click.

<!-- run: navigera -s shop cookies set consent 1 -->
<!-- run: navigera -s shop goto localhost:3000/shop -->
```console
$ navigera -s shop --pretty vitals
{
  "cls": 0,
  "fcp": 604,
  "inp": null,
  "interactions": 0,
  "lcp": 604,
  "lcp_element": "h1",
  "load": 612.1,
  "rating": {
    "cls": "good",
    "fcp": "good",
    "lcp": "good",
    "ttfb": "good"
  },
  "ttfb": 564.8
}
```

| Value | What it is | Good up to |
|---|---|---|
| `ttfb` | The first byte of the answer, in ms | 800 |
| `fcp` | The first thing on the screen | 1,800 |
| `lcp` | The largest thing on the screen, usually a picture or a heading | 2,500 |
| `cls` | How much the page jumped while loading | 0.1 |
| `inp` | The slowest answer to a click or a key | 200 |

`lcp_element` and its like name the element to look at. `inp` needs clicks first, and the browser keeps only answers slower than 104 ms, so `null` there is good news.

`vitals` waits for the page's data, and then for the pictures in view and the fonts, up to three seconds each. If something takes longer, a note names it, because `lcp` and `cls` can still grow. After the first click or key, only `cls` can.

`fcp` and `lcp` are `null` on a page that stays empty, and in a tab in the background.

To see a phone's numbers, run `set cpu 4` and `set network fast-3g` before you open the page.

## cdp

Sends any command of the Chrome DevTools Protocol, for what no command here does.

```console
$ navigera -s shop cdp Emulation.setPageScaleFactor '{"pageScaleFactor": 2}'
{"result":{}}
```

| Option | What it does |
|---|---|
| `--listen <events>` | Also collects these events: `--listen Network.requestWillBeSent`, or `Network.*` |
| `--for <ms>` | How long `--listen` collects (1,000) |
| `--browser` | Sends it to the browser, not to the tab |
| `--list <name>` | What this browser knows: `--list` for all areas, `--list Emulation` for one, `--list Emulation.setCPUThrottlingRate` for a command's parameters |

The few commands that would cut navigera off from the page are refused. So are all of them in a session with `--allow-domains`, and over MCP unless `NAVIGERA_MCP_ALLOW_CDP=1` is set.
