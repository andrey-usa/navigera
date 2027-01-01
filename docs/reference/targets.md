# Name an element

Every command that acts on an element needs to know which one. There are seven ways to say it, and they all work with every such command.

| Way | Example | Good for |
|---|---|---|
| A ref | `click 116` | Right after `ax`: nothing is shorter or more exact |
| Its text | `--text "Add to cart"` | What a person would read out |
| Role and name | `--role button --name "Save"` | Scripts and tests: it survives a redesign |
| A field's label | `--label Email` | Forms |
| A field's placeholder | `--placeholder "Search"` | Forms without labels |
| A test id | `--testid submit-order` | Pages that have `data-testid` |
| CSS | `--selector "#total"` | Anything else |

<!-- run -->
<!-- run: navigera -s shop start -->
<!-- run: navigera -s shop goto localhost:3000/shop -->
<!-- run: navigera -s shop ax -->
```console
$ navigera -s shop click --role button --name "Add Nickel Hinge to cart"
~ link "Cart 1" [ref=9] url=/cart
+ status: Added to cart
$ navigera -s shop fill --label "Search products" "hinge"
ok
$ navigera -s shop get text --selector "h1"
Shop
```

`press` and `type` start with a key or a text, so there a ref needs its option: `press Enter --ref 116`.

## How a match is chosen

Upper and lower case don't matter. An exact match wins over a partial one, something you can act on wins over plain text, and a visible element wins over a hidden one. While a dialog is open, what is in it wins over what is behind it. The text of a label stands for its field.

If the element isn't there yet, or only a hidden one is, the command waits for it, up to 5 seconds.

## When several match

`--near` picks the match whose own part of the page (its card, row or section) shows some text. It keeps working when the list changes its order:

```console
$ navigera -s shop click --role button --name "Add" --near "Copper Widget"
~ link "Cart 2" [ref=9] url=/cart
+ status: Added to cart
```

`--nth` picks by position, counting from 0. `--nth -1` is the last one.

## Frames and web components

A form in a frame (an iframe), or a button in a web component, is found without any extra word. Two options help when you need to be exact:

- `--frame "#billing"` looks only inside that frame. For a frame in a frame, write `--frame "#outer >> #inner"`.
- `>>>` in a CSS selector steps into a web component: `--selector "acme-coupon >>> button"`.

> [!NOTE]
> In your own browser (`--attach`), a frame from another site can only be reached by ref.

## Turn a ref into something that lasts

A ref belongs to one page in one session. For a script, ask `locate` how to find that element again. The most stable way comes first:

```console
$ navigera -s shop locate --selector "article button"
{"locators":[{"flags":["--role","button","--name","Add Nickel Hinge to cart"],"kind":"role"},{"flags":["--label","Add Nickel Hinge to cart"],"kind":"label"},{"flags":["--text","Add to cart"],"kind":"text"},{"flags":["--selector","#grid > article:nth-of-type(1) > button"],"kind":"css"}]}
```
