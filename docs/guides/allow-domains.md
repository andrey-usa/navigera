# Limit where a session can go

Give a session a list of sites, and it can reach nothing else. Use it when an agent reads pages you don't control.

<!-- run -->
```console
$ navigera -s shop start --allow-domains localhost
{"session":"shop"}
$ navigera -s shop goto localhost:3000/shop
{"allow_domains":{"denied":[],"docs_only":false,"entries":["localhost"]},"title":"Shop — Acme Supply"}
$ navigera -s shop goto https://example.com
error: goto https://example.com: refused by --allow-domains: example.com is not in this session's allowlist, so the navigation was blocked (net::ERR_BLOCKED_BY_CLIENT)
```

The list covers everything the page does: opening pages, loading pictures and scripts, calling APIs, and every step of a redirect. `status` shows which sites were refused and how often.

## Write the list

- Separate names with commas: `--allow-domains shop.example,cdn.example`.
- `*.example.com` covers every subdomain. Add `example.com` too if you need the site itself.
- Give names only, without `https://`, a port or a path. A list with a mistake in it stops `start`, so you never run without a limit by accident.

To set it for every session, use `NAVIGERA_ALLOW_DOMAINS`. The [MCP server](../agents/mcp.md) takes the same option: `navigera mcp --allow-domains example.com`.

`reset` keeps the list. `reset --all` drops it.

## What it doesn't stop

> [!IMPORTANT]
> This limits where the browser goes. It isn't a wall around your data.

- Chrome doesn't let navigera check WebSocket connections, so a page can still open one to another site.
- It looks at the site's name only. `http` and `https`, and all ports, count as the same.
- In the shared browser, a site's service worker can make requests of its own. Add `--own-browser` to check those too.
- `file:`, `data:` and `blob:` addresses have no site name, so they pass.

## Only the pages you open

`--allow-domains-docs-only` checks the pages the session opens, and lets those pages load what they want from anywhere. It keeps an agent on your site. It doesn't keep data in.

Next: [hand the agent your browser](your-browser.md), with a list like this one.
