# Lightpanda

Lightpanda is a small headless browser made for automation. Choose it to read many pages, or to run many sessions, with little memory.

> [!NOTE]
> navigera's support for Lightpanda is experimental. CI tests it on Lightpanda's newest stable release, and this page describes release 1.0.10.

## Start a session

Install [Lightpanda](https://github.com/lightpanda-io/browser#quick-start) first. navigera finds `lightpanda` on your `PATH`, or where `LIGHTPANDA_BIN` points. Then name the engine at `start`:

<!-- run -->
```console
$ navigera -s shop start --engine lightpanda
{"session":"shop"}
$ navigera -s shop goto localhost:3000/shop
{"title":"Shop — Acme Supply"}
$ navigera -s shop ax
page "Shop — Acme Supply" http://localhost:3000/shop
- banner:
  - link "Acme Supply" [ref=8] url=/
  - link "Shop" [ref=10] url=/shop
  - link "Docs" [ref=12] url=/docs
  - link "Support" [ref=14] url=/support
  - link "Cart 0" [ref=16] url=/cart
  - link "Account ▾" [ref=27] url=#
- main:
  - heading "Shop" [level=1]
  - searchbox "Search products" [ref=55]
  - combobox "Category" [ref=58] value="All categories" options: "All categories", "Drive", "Fasteners", "Mechanical", "Mounting", "Plumbing"
  - combobox "Sort by" [ref=73] value="Featured" options: "Featured", "Price: low to high", "Price: high to low", "Name"
  - status: Showing 12 of 60 products
  - article:
    - heading "Nickel Hinge" [level=3]: link [ref=103] url=/shop/p/141
…
```

Every command after `start` is the same as on Chrome:

```console
$ navigera -s shop click --role button --name "Add Nickel Hinge to cart"
~ link "Cart 1" [ref=16] url=/cart
+ status: Added to cart
```

To make it your default, set `NAVIGERA_ENGINE=lightpanda`.

In the benchmark session, with one tab, Lightpanda used 34 MB of memory and navigera finished in 0.11 s ([run 51485704073](https://github.com/andrey-usa/navigera/actions/runs/51485704073)).

## One tab

Lightpanda has one tab. When a link asks for a new one, navigera loads the page in the tab you have and tells you:

```console
$ navigera -s shop click --text Docs
note: the page opened http://localhost:3000/docs in a new tab; the lightpanda engine has one tab, so it was loaded here
{"title":"Docs — Acme Supply","url":"http://localhost:3000/docs"}
```

`tab-new` says that you need Chrome for it. If a site sends you back and forth between tabs, start that session on Chrome.

## Plain screenshots

`screenshot` and `pdf` show the text and the links in their places, without colors, borders or images. That is enough to see what a page says. To see what your users see, take the screenshot on Chrome.

Three commands need a page drawn in full, so they stop with an error here: `a11y`, `vitals` and `screencast`.

## Clicks and dialogs

- A click goes through even when something covers the button. Chrome sessions [stop and name the cover](clicks-and-waits.md#something-covers-the-element).
- If one script opens two dialogs in a row, the first gets the answer you chose and the second is dismissed. The output reports both.
- `ax` lists what a web component holds at the end of the page, under `shadow root of <tag>`. Click those elements by name, with `--text`.

## With an allowlist

A page that a link opens in a new tab can send its first request before navigera can check it against [`--allow-domains`](../guides/allow-domains.md). navigera closes such a page at once, never loads it in your tab, and tells you that the request may have gone out.

If nothing at all may leave the list, use Chrome.

> [!TIP]
> Skip Lightpanda 1.0.9: it doesn't report pages that links open in a new tab, so navigera can't follow them. Releases 1.0.8 and 1.0.10 are fine.
