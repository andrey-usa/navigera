# Moli and Obscura

Moli and Obscura are two newer headless browsers. Both open tabs and lay pages out, so most commands work on them as they do on Chrome.

> [!NOTE]
> navigera's support for both is experimental. This page describes Moli 1.1.35 and Obscura 0.2.9.

## Moli

Install [Moli](https://github.com/lexmount/moli) first. navigera finds `moli` on your `PATH`, or where `MOLI_BIN` points.

<!-- run -->
```console
$ navigera -s shop start --engine moli
{"session":"shop"}
$ navigera -s shop goto localhost:3000/shop
{"title":"Shop — Acme Supply"}
$ navigera -s shop ax --selector main
page "Shop — Acme Supply" http://localhost:3000/shop
- main:
  - heading "Shop" [level=1]
  - searchbox "Search products" [ref=2000000076]
  - combobox "Category" [ref=2000000081] options: "All categories (selected)", "Drive", "Fasteners", "Mechanical", "Mounting", "Plumbing"
  - combobox "Sort by" [ref=2000000098] value="featured" options: "Featured (selected)", "Price: low to high", "Price: high to low", "Name"
  - status: Showing 12 of 60 products
  - article:
    - heading "Nickel Hinge" [level=3]: link [ref=2000000115] url=/shop/p/141
    - text: Mounting · ★ 4.1 $34.19
    - button "Add Nickel Hinge to cart" [ref=2000000124]: Add to cart
…
$ navigera -s shop screenshot shop.png
{"bytes":5483152,"path":"/home/you/project/shop.png"}
```

Tabs, dialogs, pop-ups and screenshots work as on Chrome. In the benchmark session Moli used 155 MB of memory and navigera finished in 0.63 s ([run 51485704073](https://github.com/andrey-usa/navigera/actions/runs/51485704073)).

A page's outline reads a little differently:

- Refs are long numbers. Use them as they are: `click 2000000124`.
- A dropdown shows the value its form sends (`featured`) and marks the chosen option `(selected)`.
- A file field is called `file`, where Chrome says `button`.

On [a site behind basic auth](../guides/sign-in.md#open-a-site-behind-basic-auth), a page that a link opens in a new tab isn't signed in. Open its address with `goto`.

With [`--allow-domains`](../guides/allow-domains.md), Moli's WebSockets, shared and service workers, and pages that a link opens in a new tab aren't checked. If nothing may leave the list, use Chrome.

Use Moli 1.1.28 or later. With an older release navigera has to ask for a tiny screenshot before each read, which takes longer on big pages.

CI tests Moli's newest stable release on every push.

<!-- run: navigera -s shop quit -->

## Obscura

Install [Obscura](https://github.com/h4ckf0r0day/obscura) so that `obscura` is on your `PATH`, or set `OBSCURA_BIN`.

```console
$ navigera -s shop start --engine obscura
{"session":"shop"}
$ navigera -s shop goto localhost:3000/shop
{"title":"Shop — Acme Supply"}
$ navigera -s shop click --role button --name "Add Nickel Hinge to cart"
ok
```

What to know before you pick it:

- A link that asks for a new tab opens in the tab you have. `tab-new` works.
- `ax` lists what a frame or a web component holds at the end of the page, without refs. Click those elements by name, with `--text`.
- `alert`, `confirm` and `prompt` are answered and reported as on Chrome, but only for the page itself. Inside a frame, Obscura answers them on its own.
- A click inside a web component comes from the page's side, so a page that checks `isTrusted` can tell.
- `select --add` (several options at once) and the page's `Clipboard` API are missing.
- `set credentials` needs the site as well as the name and the password. The page is then signed in, but the requests its scripts send aren't.
- It takes no [list of sites](../guides/allow-domains.md): `start --allow-domains` stops with an error.

CI doesn't test Obscura. Its last CI run was on 0.2.7 ([run 45312041662](https://github.com/andrey-usa/navigera/actions/runs/45312041662)), and the same tests passed on 0.2.9 on a Linux machine in December 2026.
