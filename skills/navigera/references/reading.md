# Reading a page: `ax`

```text
page "Checkout — Acme" http://shop.test/checkout
- banner:
  - link "Cart 2" [ref=9] url=/cart
- main:
  - heading "Checkout" [level=1]
  - textbox "Full name" [ref=21]
  - combobox "Country" [ref=22] value="Select…" options: "Canada", "Mexico", …
  - group "Shipping speed":
    - radio "Standard (5–8 days)" [ref=24]
    - radio "Express (1–2 days)" [checked, ref=25]
  - Iframe "Card payment":
    - document "Card details":
      - textbox "Card number" [ref=41]
  - button "Place order" [ref=30]
```

- `[ref=N]` marks what you can act on: pass the number to `click`/`fill`/
  `select`/… (`@12`, `e12` and `ref=12` work too). A ref whose element the
  page drew again (same role, name and place), or that an action loaded
  again with its page, still works, and a note names the new ref. On another
  page, after `goto` or `reload`, or when the element is gone or can't be
  told from others, the ref is refused: take a fresh `ax`.
- `clickable [ref=N]: <text>` is something the page made clickable without
  saying so (a row, a card, an icon): click it by ref like a button, before
  reaching for `eval`. One with no text shows its `#id` or `.class` and
  what the page marks it with (`icon="fa-trash"`, `data-tooltip="Archive"`,
  `img="home.png"`).
- A cut text ends `… (+N chars: get text <ref>)`: that command reads it all.
  A snapshot that cut anything says so on its second line. Before a reading
  or compliance judgment (terms, policies, contracts), read in full: `text`
  (the whole page as it reads), `text --selector main`, or `ax --full-text`.
- A table row is one line: `row: "A-1042" | "Due" | button "Pay" [ref=31]`,
  under its table's `columns:`. A row printed over several lines has a cell
  with several things in it, or fewer cells than the table has columns (an
  empty cell is not in the tree): read those by the cells themselves.
- Nesting shows what belongs together (which "Add to cart" sits in which
  product). Iframes and open shadow DOM are included; links show their `url=`.
- Collapsed or hidden content (closed `<details>`, hover menus, inactive
  tabs) is **not** in the tree until you open it: click the toggle or
  `hover` the menu, then `ax` again.
- Big page: `ax --selector "#results"` or `ax 57` (a ref), `--limit <lines>`
  (default 2000).
- An element on a long page by a word of its name: `ax --grep "<word>"`
  prints the lines that mention it under the containers they sit in, with
  refs to act on (`--limit <lines>`, 30 by default). A match in a table
  row or a list item (a search result) comes with the rest of it: the
  other cells, the title above a snippet. Plain words, not a regular
  expression; `a|b` for either.
- A table's rows in order (after a sort, the first three): `text
  --selector table`, one row a line.
- A search engine's result link prints the page it goes to (`url=`), so
  `ax --grep "nodejs.org"` finds a result by its site.
- One fact from a long page (a default, a price, a date): `text --grep
  "<word or phrase>"` prints the passages that mention it with the lines
  around them (`--context <lines>`, `--limit <passages>`), a few hundred
  bytes instead of the page. Several words match in any order when the
  phrase is nowhere.
- A list, one item a line: `text --selector '#items'` (quote a selector:
  an unquoted `#` starts a shell comment). Many items as data: one `eval`
  that returns JSON:
  `navigera -s work eval "() => [...document.querySelectorAll('.item')].map(e => e.innerText)"`
