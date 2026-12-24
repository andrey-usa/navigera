# Check a page as your users see it

Look at your page on a phone, in dark mode and on a slow network, and find its errors, its accessibility problems and what makes it slow.

## On a phone

<!-- run -->
<!-- run: navigera -s shop start -->
```console
$ navigera -s shop set device "iPhone 15"
{"device":"iPhone 15","mobile":true,"scale":3.0,"viewport":[393,852]}
$ navigera -s shop goto localhost:3000/shop
{"title":"Shop — Acme Supply"}
$ navigera -s shop screenshot phone.png
{"bytes":285816,"path":"/home/you/project/phone.png"}
```

The page gets the phone's screen, touch and user agent. `set device off` goes back to a desktop window, and `set viewport 768 1024` is any size you like.

## In dark mode

```console
$ navigera -s shop set media dark
{"media":"dark"}
$ navigera -s shop screenshot dark.png
{"bytes":285701,"path":"/home/you/project/dark.png"}
```

`light`, `print` and `reduced-motion` work the same way.

## Errors in the console

```console
$ navigera -s shop errors
(no errors)
$ navigera -s shop network --failed
#3 GET 404 Other /favicon.ico 3.0 KB 3 ms
```

`errors` lists what the page's code got wrong, and `network --failed` lists the requests that didn't come back.

## Accessibility

```console
$ navigera -s shop --pretty a11y
{
  "axe": "4.14.0",
  "by_impact": {
    "serious": 12
  },
  "rules": [
    {
      "count": 12,
      "help": "Elements must have their visible text as part of their accessible name",
      "impact": "serious",
      "more": 7,
      "nodes": [
        {
          "html": "<button data-add=\"141\" aria-label=\"Add Nickel Hinge to cart\">Add to cart</button>",
          "ref": 25,
          "selector": "button[data-add=\"141\"]"
        },
…
```

The worst problems come first, each with the elements it is about. This shop has a common one: its buttons say "Add to cart", but a screen reader hears another name. Whoever controls a computer by voice and says "click Add to cart" may get no answer.

[`a11y`](../reference/commands-emulate.md#a11y) has the options, for example to leave a rule out.

## Speed

Measure as a mid-range phone on a slow connection would. Set both before you open the page:

```console
$ navigera -s shop set cpu 4
{"cpu":4.0}
$ navigera -s shop set network fast-3g
{"down_kbps":1440.0,"latency_ms":562.5,"network":"fast-3g","up_kbps":675.0}
$ navigera -s shop goto localhost:3000/shop
ok
$ navigera -s shop --pretty vitals
{
  "cls": 0,
  "fcp": 616,
  "inp": null,
  "interactions": 0,
  "lcp": 624,
  "lcp_element": "#cookie > span",
  "load": 619.8,
  "rating": {
    "cls": "good",
    "fcp": "good",
    "lcp": "good",
    "ttfb": "good"
  },
  "ttfb": 564.3
}
```

Each value has a rating: `good`, `needs-improvement` or `poor`. `lcp_element` is the element your visitors wait for the longest. [`vitals`](../reference/commands-emulate.md#vitals) explains the rest.

## Compare before and after

Keep the pictures of both, and look at them side by side:

```sh
navigera -s shop screenshot before.png --full-page
# change your code, then
navigera -s shop reload
navigera -s shop screenshot after.png --full-page
```

Next: [mock the server](mock.md), to see your page when an API fails.
