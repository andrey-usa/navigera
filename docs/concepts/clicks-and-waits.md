# Clicks and waits

navigera waits for a page the way a careful person would, and tells you when a click didn't do what you expected. You rarely need a `sleep`.

## What it waits for

Before a command acts or reads, it waits for:

- *the page*, if the last step opened a new one;
- *the element*, up to 5 seconds, until it is there, visible and enabled;
- *movement*, until a sliding dialog or menu holds still;
- *data*: before `ax` and `screenshot`, until the page has fetched nothing for half a second, up to 3 seconds.

So this prints the products, not "Loading…":

<!-- run -->
<!-- run: navigera -s shop start -->
```console
$ navigera -s shop goto localhost:3000/shop
{"title":"Shop — Acme Supply"}
$ navigera -s shop ax --grep Showing
page "Shop — Acme Supply" http://localhost:3000/shop
1 line with "Showing", under their containers:
- main: status: Showing 12 of 60 products
```

When data takes longer, the output names the request that is still open. So does the next read, so you know that the page isn't complete yet.

A page that asks its server for news every few seconds, or keeps a request open to hear of it, doesn't hold you up: navigera sees the pattern and leaves those requests out.

## Something covers the element

A click lands on whatever is in front. If a cookie banner or another box covers your button, navigera first scrolls to see if the button comes free. If it doesn't, the command stops and names the cover and the buttons on it.

Say a newsletter box has opened over the page:

<!-- run: navigera -s shop eval "() => { const d = document.createElement('div'); d.setAttribute('role','dialog'); d.setAttribute('aria-label','Newsletter'); d.style.cssText='position:fixed;inset:0;background:#fff;z-index:99'; d.innerHTML='Get 10% off your first order <button>Subscribe</button> <button onclick=\"this.parentNode.remove()\">No thanks</button>'; document.body.append(d); }" -->
<!-- run: navigera -s shop ax -->
```console
$ navigera -s shop click --role button --name "Add Nickel Hinge to cart"
error: click role="button" name="Add Nickel Hinge to cart": the element is covered by div "Get 10% off your first order Subscribe N" at its centre (it stayed put with controls of its own for 1066 ms; a user's click would land there). Close it with one of its controls (`click --text "Subscribe"`, `click --text "No thanks"`) or wait for it to go; to click anyway, --force sends the click to the element without the mouse
$ navigera -s shop click --text "No thanks"
- dialog "Newsletter":
- text: Get 10% off your first order
- button "Subscribe" [ref=283]
- button "No thanks" [ref=286]
```

A box with nothing to press on it, such as a "Saving…" layer, gets more time: navigera waits for it to go.

`click --force` sends the click to the element anyway, without the mouse. A person couldn't do that, so keep it for last.

## Nothing happened

A click that changes nothing says so, with `no_effect`. Here the menu opened because the mouse moved over it, not because of the click:

<!-- run: navigera -s shop ax -->
```console
$ navigera -s shop click --text Account
{"no_effect":"the click itself changed nothing at once: these lines came with the mouse moving there, or a little later"}
+ link "Orders" [ref=45] url=/account
+ link "Preferences" [ref=47] url=/preferences
+ link "API" [ref=49] url=/account/api
+ link "Sign in" [ref=51] url=/login
+ link "Sign out" [ref=53] url=/logout
```

The usual reason is a page that isn't ready: the button is there, but its code hasn't loaded. navigera handles the common case for you. If nothing on the page was listening yet, it waits for the code to arrive and clicks once more, and the output says `clicked_again`.

It never repeats a click that the page may have heard, so an order isn't placed twice.

## Other things it tells you

| In the output | What happened |
|---|---|
| `not_submitted` | The browser held a form back because a field isn't right. It names up to three fields and the browser's message for each |
| `click_missed` | The page moved the button between press and release, so the click went elsewhere. Look at the page before you try again |
| `synthetic_click` | The mouse couldn't reach the element, so navigera sent the click directly |
| `note: … dialog … was accepted` | The page asked something with an `alert` or `confirm`. [`dialog`](../reference/commands-sessions.md#dialog) sets the answer |
| `note: the page threw …` | The page's own code failed during your step. `errors` lists the messages |
| `note: the page is too busy to answer …` | `errors` or `console` waited a second and the page's code was still running. Run it again in a moment |
| `note: still open after 3.0 s: GET /orders …` | This request hadn't finished when the page was read. If something is missing, read again |

## Wait for something yourself

When only you know what "done" looks like, say it:

```sh
navigera -s shop wait --text "Order confirmed"
navigera -s shop wait --gone ".spinner"
navigera -s shop wait --url /orders/
```

A `wait` stops as soon as the condition holds. See [`wait`](../reference/commands-act.md#wait) for the others: a file download, a line of JavaScript, a quiet network.

## Change how long it waits

| Setting | Default | What it covers |
|---|---|---|
| `--timeout-ms`, after a command on an element | 5 s | Waiting for that element |
| `--wait-ms` | 5 s | The same, for every command of a session when given to `start` |
| `--timeout-ms`, before the command | 35 s | Opening a page |
| `--no-wait`, with `ax` or `screenshot` | off | Reads at once, without waiting for data |
| `set network-quiet <ms>` | 0.5 s | How long the network has to be quiet |
