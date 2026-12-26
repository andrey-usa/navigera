# Read the page

Commands that open a page and tell you what is on it. None of them changes anything on the page.

## goto

Opens a page and waits until it has loaded.

<!-- run -->
<!-- run: navigera -s shop start -->
```console
$ navigera -s shop goto localhost:3000/shop
{"title":"Shop — Acme Supply"}
```

You can leave out the beginning: `example.com` opens over `https://`, and `localhost:3000` over `http://`. An address that turns out to be a download leaves you on the page you were on, and prints where the file is. If a site asks for a name and password first, [give it a login](../guides/sign-in.md#open-a-site-behind-basic-auth).

| Option | What it does |
|---|---|
| `--wait load` | Waits for everything on the page (the default) |
| `--wait domcontentloaded` | Waits for the page, not for its pictures. Good for a page that never finishes |
| `--wait commit` | Returns as soon as the page starts to arrive |

## back, forward and reload

As the buttons in any browser do. When the page doesn't come, they end with an error that says why, as `goto` does.

```sh
navigera -s shop back
navigera -s shop forward
navigera -s shop reload
```

## ax

Prints the page as an outline, with a ref on everything you can click or fill in. [The page outline](../concepts/outline.md) explains how to read it.

```console
$ navigera -s shop ax --selector main
page "Shop — Acme Supply" http://localhost:3000/shop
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
    - text: Mechanical · ★ 3.9 $15.36
…
```

Name an element, as in any command, to read only that part of the page.

| Option | What it does |
|---|---|
| `--grep <words>` | Only the lines that mention the words, and what they sit in. `"red\|blue"` finds either |
| `--limit <lines>` | Stops after so many lines (2,000), where a table's cells count too. With `--grep`: after so many matches (30) |
| `--max-depth <n>` | Leaves out what is nested deeper than this |
| `--full-text` | Doesn't cut long texts |
| `--refs all` | A ref on every line, not only on what you can use |
| `--no-wait` | Reads at once, without waiting for data to arrive |
| `--format json` | The outline as a flat JSON list |
| `--all` | Every node of the browser's accessibility tree, as JSON |

## text

Prints the page's words as a person would read them.

```console
$ navigera -s shop text --selector "article"
Nickel Hinge
Mounting · ★ 4.1
$34.19
Add to cart
```

On a long page, ask for the passages that mention something:

```console
$ navigera -s shop goto localhost:3000/docs
{"title":"Docs — Acme Supply"}
$ navigera -s shop text --grep "shipping takes"
1 passage with "shipping takes":
9: Shipping
11: Standard shipping takes 5–8 business days; Express takes 1–2.
13: Returns
```

| Option | What it does |
|---|---|
| `--selector <css>` | One part of the page |
| `--grep <words>` | The passages with these words. Capitals don't matter |
| `--context <lines>` | With `--grep`: lines shown around each match (1) |
| `--limit <passages>` | With `--grep`: how many passages (5) |

## get

Prints one value.

```console
$ navigera -s shop get text --selector h1
Acme Supply documentation
$ navigera -s shop get count "main h2"
3
$ navigera -s shop get attr href --text Shipping
#shipping
```

| Write | You get |
|---|---|
| `get text <target>` | The element's text |
| `get value <target>` | What a field holds |
| `get attr <name> <target>` | One attribute |
| `get style <property> <target>` | One CSS property, as the browser computed it |
| `get html <target>`, `get outer <target>` | The HTML inside the element, or with the element itself |
| `get box <target>` | Its place and size: `{x, y, width, height}` |
| `get checked <target>` | Whether a checkbox is checked |
| `get count <css>` | How many elements match |
| `get title`, `get url` | The page's title, or its address |

## is

Answers `true` or `false`.

```console
$ navigera -s shop is visible --selector h1
true
$ navigera -s shop is visible --text "Add to cart"
false
```

You can ask for `visible`, `hidden`, `enabled`, `disabled`, `checked`, `editable` and `focused`. An element that isn't there is not visible, so `is visible` doesn't fail on it.

## title and url

`title` prints the page's title. `url` prints the address and which tab you are on.

```console
$ navigera -s shop title
Docs — Acme Supply
$ navigera -s shop url
{"title":"Docs — Acme Supply","url":"http://localhost:3000/docs"}
```

## eval

Runs JavaScript in the page and prints the result.

```console
$ navigera -s shop eval "() => document.links.length"
14
```

A function is called, `await` works, and a promise is waited for.

| Option | What it does |
|---|---|
| `--file <path.js>` | Reads the script from a file |
| `-` | Reads it from what you pipe in |
| `--main` | In an [Electron app](../concepts/electron.md#run-code-in-the-main-process): runs in its main process |

## locate

Says how to find an element again without its ref, the most stable way first. Use it to turn a session into a script or a test.

```console
$ navigera -s shop goto localhost:3000/login
{"title":"Sign in — Acme Supply"}
$ navigera -s shop locate --selector "input[type=email]"
{"locators":[{"flags":["--role","textbox","--name","Email"],"kind":"role"},{"flags":["--label","Email"],"kind":"label"},{"flags":["--selector","#email"],"kind":"css"}]}
```

Each way is checked on the page first, so all of them find this element and no other. A password field is marked `"secret": true`.

## console and errors

`console` prints what the page logged, together with failed loads and uncaught errors. `errors` prints only the errors.

<!-- run: navigera -s shop eval "() => { console.log('cart ready'); console.error('no price for item 7') }" -->
```console
$ navigera -s shop console
[log] cart ready  (navigera-eval:1)
[error] no price for item 7  (navigera-eval:1)
$ navigera -s shop errors
[error] no price for item 7  (navigera-eval:1)
```

| Option | What it does |
|---|---|
| `--level <level>` | Only `error`, `warn`, `info`, `log` or `debug` |
| `--limit <n>` | The most messages to print (200) |
| `--clear` | Empties the list after printing it |
| `--json` | JSON, not lines |

A tab keeps its last 1,000 messages.

## network

Lists what the page requested: a number, the method, the status, the kind, the address, the size and the time.

<!-- run: navigera -s shop goto localhost:3000/shop -->
```console
$ navigera -s shop network --type fetch
#2 GET 200 Fetch /api/products?page=0 1.5 KB 3 ms
#7 GET 200 Fetch /api/products?page=0 1.5 KB 3 ms
```

With a number, it prints that request in full: headers, what was sent, and the answer.

```console
$ navigera -s shop --pretty network 7
{
  "body": "{\"items\": [{\"id\": 141, \"name\": \"Nickel Hinge\", …",
  …
  "method": "GET",
  "mime": "application/json",
  "ms": …,
  …
  "size": 1495,
  "status": 200,
  "type": "Fetch",
  "url": "http://localhost:3000/api/products?page=0"
}
```

| Option | What it does |
|---|---|
| `--filter <text>` | Only addresses with this text |
| `--type <kind>` | Only `fetch`, `xhr`, `document`, `script`, `image` and so on |
| `--failed` | Only requests that failed |
| `--since <n>` | Only requests after number n |
| `--limit <n>` | The most requests to print (100) |
| `--clear` | Empties the list after printing it |
| `--body-file <file>` | With a number: saves the whole answer to a file |
| `--har <file>` | Saves every request to a HAR file, which [`route --har`](commands-state.md#route) can play back |

A tab keeps its last 1,000 requests.
