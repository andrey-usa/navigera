# Output and exit codes

navigera prints as little as it can: an answer, or what your action changed. This page shows how to read it, and how to get JSON for a program.

## What an action prints

Once `ax` has read a page, each action prints the lines of the outline that changed:

<!-- run -->
<!-- run: navigera -s shop start -->
<!-- run: navigera -s shop goto localhost:3000/shop -->
<!-- run: navigera -s shop ax -->
```console
$ navigera -s shop click --role button --name "Add Nickel Hinge to cart"
~ link "Cart 1" [ref=9] url=/cart
+ status: Added to cart
```

| Line starts with | Meaning |
|---|---|
| `+` | New on the page |
| `-` | Gone from the page |
| `~` | The same element, now reading differently |

`ok` means nothing in the outline changed. After `fill`, it means the field took your text.

> [!NOTE]
> A form that comes back at the same address, such as a failed sign-in, prints `ok` too. Run `ax` to see what it says.

An action that leads to another page prints that page's title and address:

```console
$ navigera -s shop click --text "Cart 1"
{"title":"Cart — Acme Supply","url":"http://localhost:3000/cart"}
```

A change of more than 40 lines ends with a count of the rest.

## What a read prints

A read prints its value and nothing else, so you can use it in a script:

```console
$ navigera -s shop get text --selector h1
Your cart
$ total=$(navigera -s shop text --selector "#subtotal"); echo "The cart holds $total"
The cart holds $34.19
```

## Notes

Something you should know, but that isn't an error, comes on a line of its own: a dialog that was answered, a new tab, an error in the page's code. Notes go to stderr, so they never mix with a value you capture.

```text
note: confirm dialog "Remove this item from your cart?" was accepted
```

## Errors and exit codes

Errors go to stderr and say what to do next:

```console
$ navigera -s shop get text --selector "#nothing"
error: get text selector "#nothing": no element matches selector "#nothing" within 5000 ms (run `ax` to see the page and act on a ref from it)
```

| Exit code | Meaning |
|---|---|
| 0 | It worked |
| 1 | The step failed |
| 2 | The command line is wrong, for example an unknown command or option |

## JSON for programs

`--output json` prints one line of JSON for every command, errors included:

```console
$ navigera -s shop --output json title
{"elapsed_ms":0.995,"id":1,"ok":true,"result":"Cart — Acme Supply"}
$ navigera -s shop --output json get text --selector "#nothing" --timeout-ms 100
{"elapsed_ms":103.344,"error":"get text selector \"#nothing\": no element matches selector \"#nothing\" within 100 ms (run `ax` to see the page and act on a ref from it)","id":1,"ok":false}
```

A result can also hold `dialogs`, for the dialogs the page opened, and `new_tabs`.

In a script, `jq` takes the part you need:

```console
$ navigera -s shop --output json title | jq -r .result
Cart — Acme Supply
```

| Option | What you get |
|---|---|
| `--output compact` | The short form on this page (the default) |
| `--output raw`, or `--raw` | The result alone, not folded |
| `--output json` | One JSON object for each command |
| `--pretty` | JSON over several lines, for reading |

`NAVIGERA_OUTPUT=json` sets the form for every command in a shell. An option on the command line wins.
