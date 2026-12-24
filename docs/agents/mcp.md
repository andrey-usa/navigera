# The MCP server

Use navigera from Cursor, VS Code, Claude Desktop and other apps that take their tools over the [Model Context Protocol](https://modelcontextprotocol.io).

If your agent can run shell commands, [the skill](skill.md) is simpler: there's nothing to configure.

## Add it to your app

Your app starts the server itself. Put this in its settings:

### Cursor, Claude Desktop, Cline, Roo Code

```json
{
  "mcpServers": {
    "navigera": { "command": "navigera", "args": ["mcp"] }
  }
}
```

It goes in `.cursor/mcp.json`, `claude_desktop_config.json`, `cline_mcp_settings.json` or `.roo/mcp.json`.

### VS Code

In `.vscode/mcp.json`:

```json
{
  "servers": {
    "navigera": { "type": "stdio", "command": "navigera", "args": ["mcp"] }
  }
}
```

### Kilo Code

In `kilo.json`:

```json
{
  "mcp": {
    "navigera": { "type": "local", "command": ["navigera", "mcp"] }
  }
}
```

### Continue

In `config.yaml`:

```yaml
mcpServers:
  - name: navigera
    command: navigera
    args: [mcp]
```

### From a terminal

```sh
claude mcp add navigera -- navigera mcp
cline mcp install navigera -- navigera mcp
```

### With nothing installed

If you have Node, `npx` can fetch navigera the first time:

```json
{
  "mcpServers": {
    "navigera": { "command": "npx", "args": ["-y", "navigera", "mcp"] }
  }
}
```

In the MCP Registry, the server is `io.github.andrey-usa/navigera`.

## What the agent can do

The browser starts with the first tool call. These 13 tools are listed from the start:

| Tool | What it does |
|---|---|
| `browser_navigate` | Opens a page |
| `browser_snapshot` | Reads the page as [an outline](../concepts/outline.md) |
| `browser_click`, `browser_fill`, `browser_type`, `browser_press_key`, `browser_select_option`, `browser_scroll` | Act on an element |
| `browser_wait_for` | Waits for text, an element or an address |
| `browser_evaluate` | Runs JavaScript in the page |
| `browser_run` | Runs several steps in one call, and stops at the first that fails |
| `browser_more` | Shows the other tools, and how to call them |
| `browser_close` | Closes the browser |

The other tools stay out of the list until the agent asks for them with `browser_more`, so they cost no tokens before that:

| Tool | What it does |
|---|---|
| `browser_screenshot` | Takes a picture of the page |
| `browser_tabs` | Lists, opens, picks and closes tabs |
| `browser_handoff` | Puts the browser on your screen, and takes it back |
| `browser_hover`, `browser_mouse`, `browser_file_upload`, `browser_handle_dialog` | Act in less common ways |
| `browser_console_messages`, `browser_network_requests` | Show what the page logged and requested |
| `browser_history`, `browser_resize` | Go back or forward, change the window's size |
| `browser_webmcp_list`, `browser_webmcp_call` | Use [a page's own tools](../guides/webmcp.md) |

An action answers with what it changed on the page. With `"snapshot": true` it also returns the new outline.

## Choose the browser

Options go after `mcp` in `args`:

| To work in | Add |
|---|---|
| A window you can watch | `--headed` |
| [Your own running browser](../guides/your-browser.md) | `--auto-connect` |
| A browser that stays signed in | `--profile agent` |
| [Only the sites you list](../guides/allow-domains.md) | `--allow-domains example.com` |
| [An Electron app](../concepts/electron.md) | `--electron <app>` |

## What it can't touch

An app that uses MCP may have no other access to your files, so the browser doesn't give it any:

- `file:` pages and the browser's own `chrome://` pages don't open.
- Uploads, screenshots, downloads and saved sign-ins stay inside the folder your app has open.
- DevTools commands are refused, because they can read the cookies of every tab.

`NAVIGERA_MCP_ALLOW_FILES=1` lifts the first two limits, and `NAVIGERA_MCP_ALLOW_CDP=1` the third.
