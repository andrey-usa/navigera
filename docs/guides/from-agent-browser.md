# Switch from agent-browser

If you know agent-browser, you know most of navigera. Here is each command and its counterpart.

| agent-browser | navigera |
|---|---|
| `open <url>` | `start`, then `goto <url>` |
| `snapshot` | `ax`. `snapshot` works too |
| `click @e2` | `click 2`. `@e2` and `e2` work too |
| `fill @e3 "x"` | `fill 3 "x"` |
| `type`, `press`, `select`, `hover` | the same |
| `eval "document.title"` | the same |
| `tab`, `tab new` | `tab-list`, `tab-new`, `tab-select`, `tab-close` |
| `close` | `quit`. `close` works too |
| `--session name` | `-s name` |
| `--json` | `--output json` |

## What feels different

You open the browser yourself, with `start`, and name the session in every command. `export NAVIGERA_SESSION=work` saves you the typing.

After you have read a page once, `click` and `fill` print what they changed. You rarely need a new snapshot after each step:

```console
$ navigera -s shop click 116
~ link "Cart 1" [ref=35] url=/cart
+ status: Added to cart
```

Next: [give your agent the skill](../agents/skill.md), so it knows all this too.
