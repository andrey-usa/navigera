# The page outline

`ax` prints a page as a short outline: what is on it, with a number on everything you can click or fill in. This is how you, or your agent, see the page.

<!-- run -->
<!-- run: navigera -s shop start -->
<!-- run: navigera -s shop goto localhost:3000/shop -->
```console
$ navigera -s shop ax
page "Shop — Acme Supply" http://localhost:3000/shop
- banner:
  - link "Acme Supply" [ref=28] url=/
  - link "Shop" [ref=6] url=/shop
  - link "Docs" [ref=7] url=/docs
  - link "Support" [ref=8] url=/support
  - link "Cart 0" [ref=9] url=/cart
  - link "Account ▾" [ref=41] url=#
- main:
  - heading "Shop" [level=1]
  - searchbox "Search products" [ref=2]
  - combobox "Category" [ref=3] value="All categories" options: "All categories", "Drive", "Fasteners", "Mechanical", "Mounting", "Plumbing"
  - combobox "Sort by" [ref=4] value="Featured" options: "Featured", "Price: low to high", "Price: high to low", "Name"
  - status: Showing 12 of 60 products
  - article:
    - heading "Nickel Hinge" [level=3]: link [ref=107] url=/shop/p/141
    - text: Mounting · ★ 4.1 $34.19
    - button "Add Nickel Hinge to cart" [ref=116]: Add to cart
  - article:
    - heading "Nickel Widget" [level=3]: link [ref=119] url=/shop/p/105
…
```

It comes from the browser's accessibility tree, the same information a screen reader uses. So it holds what a person can use on the page, and leaves out the markup around it.

## Read a line

Take this line from a sign-in form:

```text
- textbox "Email" [required, ref=38] value="ada@example.com"
```

| Part | What it tells you |
|---|---|
| `textbox` | What it is: `button`, `link`, `heading`, `checkbox`, `combobox` (a dropdown) and so on |
| `"Email"` | Its name, as people see or hear it |
| `[required]` | Its state. Others are `checked`, `selected`, `disabled`, `expanded`, `collapsed`, `invalid` |
| `ref=38` | The number to act on: `fill 38 "ada@example.com"` |
| `value=` | What the field holds now |

Links show where they go in `url=`, and a dropdown lists its `options:`. Something the page made clickable without saying what it is prints as `clickable`.

What is closed isn't in the outline: a menu that opens on hover, a folded section, the next page of a list. Open it, and the next read has it.

## Refs

A ref is good for as long as its element is on the page, so one `ax` serves many commands. If the page draws the element again, navigera looks for the same kind of element with the same name in the same place and uses that. The output says when it did.

Refs also survive an action that loads the page again, as a failed sign-in does: see [when the page loads again](../reference/output.md#when-the-page-loads-again).

Another page has refs of its own. If the element is gone, or on a page you left, the command stops and asks you to read again:

```console
$ navigera -s shop click 9999
error: click ref 9999: no element has that ref now (the page changed since `ax`, or the number is wrong); run `ax` for fresh refs
```

You don't have to use refs. Any command also takes a name, a label or a CSS selector: see [name an element](../reference/targets.md).

## Read less

A long page doesn't have to be read whole. Ask for one part of it:

```console
$ navigera -s shop ax --selector "article"
page "Shop — Acme Supply" http://localhost:3000/shop
- article:
  - heading "Nickel Hinge" [level=3]: link [ref=107] url=/shop/p/141
  - text: Mounting · ★ 4.1 $34.19
  - button "Add Nickel Hinge to cart" [ref=116]: Add to cart
```

Or ask for the lines that mention a word. Each comes with the parts of the page around it, so you know where you are:

```console
$ navigera -s shop ax --grep "Copper Spring"
page "Shop — Acme Supply" http://localhost:3000/shop
2 lines with "Copper Spring", under their containers:
- main:
  - article:
    - heading "Copper Spring" [level=3]: link [ref=197] url=/shop/p/152
    - button "Add Copper Spring to cart" [ref=206]: Add to cart
```

For prose, such as an article or a help page, `text --grep` prints the passages that mention your words.

`--limit <lines>` says how long the outline may get. The default is 2,000 lines. A table's cells count as lines of their own, so a table with three columns stops after about 500 rows.

## Long texts are cut

A text over 300 characters is cut, and the line says how to get the rest: `… (+1979 chars: get text 8)`. `ax --full-text` prints every word. On a page that is short as a whole, nothing is cut.

## After an action, only the changes

Once `ax` has read a page, the commands that follow print what changed, one line for each:

<!-- run: navigera -s shop ax -->
```console
$ navigera -s shop click --role button --name "Add Nickel Hinge to cart"
~ link "Cart 1" [ref=10] url=/cart
+ status: Added to cart
```

`+` is a new line, `-` is a line that went away, and `~` is an element that now reads differently. `ok` means nothing in the outline changed. [Output](../reference/output.md) has the details.

## Pages in frames and web components

A frame's content appears inside its `Iframe` line, and an open web component's content sits where you see it on the page. Refs work in both.
