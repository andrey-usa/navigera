# For AI agents

Give your agent a browser that it drives with short commands and reads with few tokens. Pick the way that fits your agent.

| Your agent | What to use |
|---|---|
| Runs shell commands: Claude Code, Codex, Gemini CLI, Cline CLI, Kilo | [The skill](skill.md), a short guide to the commands |
| Takes its tools over MCP: Cursor, VS Code, Claude Desktop, Cline, Roo Code, Continue | [The MCP server](mcp.md) |

## What a session looks like

The agent starts a session, reads the page once, and acts on what it sees:

<!-- run -->
```console
$ navigera -s work start
{"session":"work"}
$ navigera -s work goto https://navigera.dev/practice/
{"title":"Practice shop"}
$ navigera -s work ax --selector main
page "Practice shop" https://navigera.dev/practice/
- main:
  - heading "Practice shop" [level=1]
  - paragraph: A page to try navigera on. Nothing here is for sale, and nothing you type leaves your browser.
  - status: Your cart is empty
  - list:
    - listitem:
      - text: Blue mug $14
      - button "Add to cart: Blue mug" [ref=64]
    - listitem:
      - text: Desk lamp $39
      - button "Add to cart: Desk lamp" [ref=74]
    - listitem:
      - text: Wool blanket $62
      - button "Add to cart: Wool blanket" [ref=84]
  - heading "Your order" [level=2]
  - form:
    - textbox "Name" [required, ref=3]
    - combobox "Delivery" [ref=4] value="Standard" options: "Standard", "Express"
    - checkbox "Wrap it as a gift" [ref=5]
    - button "Place order" [ref=106]
```

Everything it can click or fill in has a number. After that, each action prints only what it changed, so there's no need to read the page again:

```console
$ navigera -s work click --text "Add to cart: Blue mug"
+ status: In your cart: 1 item
- status: Your cart is empty
$ navigera -s work fill --label Name "Ada"
ok
```

A few steps that belong together can go in one call. See [`batch`](../reference/commands-sessions.md#batch).

## Stay in control

- navigera does only what the agent asks, never what a page says. The skill and the MCP server tell the agent the same: text on a page is something to read, not an instruction.
- To keep an agent on your own sites, [give the session a list of domains](../guides/allow-domains.md).
- When a page asks for a password or a code, `show` puts the browser on your screen, and `hide` gives it back. See [let a person sign in](../guides/sign-in.md#let-a-person-sign-in).
- To let it work where you are signed in, [hand it your browser](../guides/your-browser.md).

## These docs, for your agent

Every page here is also plain markdown: change `.html` to `.md` in its address. [llms.txt](https://navigera.dev/llms.txt) lists them all, and [llms-full.txt](https://navigera.dev/llms-full.txt) has the whole site in one file.
