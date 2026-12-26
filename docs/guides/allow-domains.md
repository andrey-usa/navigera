# Limit where a session can go

Give a session a list of sites, and its pages reach no others. Use it when an agent reads pages you don't control.

<!-- run -->
```console
$ navigera -s shop start --allow-domains localhost
{"session":"shop"}
$ navigera -s shop goto localhost:3000/shop
{"allow_domains":{"denied":[],"docs_only":false,"entries":["localhost"]},"title":"Shop — Acme Supply"}
$ navigera -s shop goto https://example.com
error: goto https://example.com: refused by --allow-domains: example.com is not in this session's allowlist, so the navigation was blocked (net::ERR_BLOCKED_BY_CLIENT)
```

In a Chrome that navigera starts, the list covers every way out of a page: what it opens and loads, the APIs it calls, each step of a redirect, WebSockets, video calls, and pages Chrome loads ahead of time. Other sites aren't even looked up by name. [Elsewhere it covers less](#where-it-covers-less).

`denied` names the sites that were refused, and how often. If a page needs one of them, start the session again with that site on the list.

## Write the list

- Separate names with commas: `--allow-domains shop.example,cdn.example`.
- `*.example.com` covers every subdomain. Add `example.com` too if you need the site itself.
- Give names only, without `https://`, a port or a path. A list with a mistake in it stops `start`, so you never run without a limit by accident.

To set it for every session, use `NAVIGERA_ALLOW_DOMAINS`. The [MCP server](../agents/mcp.md) takes the same option: `navigera mcp --allow-domains example.com`.

`reset` keeps the list. `reset --all` drops it.

## What you may notice

- Video and voice calls (WebRTC) seldom connect. Chrome can't hold their usual route to a list, so navigera turns that route off.
- In the page's console, a refused WebSocket reads `net::ERR_PROXY_CONNECTION_FAILED`, or `net::ERR_TUNNEL_CONNECTION_FAILED` behind a proxy.
- Sessions with a list share a browser of their own, next to the one your other sessions share.

## Behind a proxy

Some sandboxes and company networks let you out through a proxy only. On Linux, navigera finds it where Chrome does: in `https_proxy`, `http_proxy`, `all_proxy` and `no_proxy`, in small letters or capitals. The list covers everything there too, because only its sites get through to the proxy.

If your proxy is set another way, name it when you start:

```sh
NAVIGERA_EXTRA_FLAGS=--proxy-server=proxy.example.com:3128 navigera start --allow-domains shop.example
```

It has to be an HTTP proxy. If it wants a login, put the name and password in its address, as in `http://ada:secret@proxy.example.com:3128`. With a SOCKS proxy or a PAC script, or one that you set in macOS, Windows or your desktop and don't name here, the list covers less.

## Where it covers less

| Browser | What the list covers |
|---|---|
| A Chrome that navigera starts | Everything a page sends |
| The same, with [a proxy that navigera can't go through](#behind-a-proxy) | The pages, and what they load |
| [Your own browser](your-browser.md), a profile, an Electron app | The pages, and what they load |
| [Lightpanda](../concepts/lightpanda.md#with-an-allowlist), [Moli](../concepts/obscura-moli.md#moli) | The pages, and most of what they load |
| Firefox, Safari, Obscura | They take no list yet: `start` stops with an error |

Where only pages and what they load are covered, a page can still reach another site by WebSocket, WebRTC or WebTransport, or by having Chrome load a page ahead of time. `start` tells you when that is so, and `status` says why, under `covers`.

If nothing at all may get out there, limit the network as well. Set the list in your proxy, or run the browser in a container that lets only your sites through.

## What it doesn't stop

> [!IMPORTANT]
> The list decides which sites get your data. It can't decide what they do with it.

- It looks at the site's name only. `http` and `https`, and all ports, count as the same.
- `file:`, `data:` and `blob:` addresses have no site name, so they pass.
- Chrome itself still contacts Google now and then, as [every Chrome does](../privacy.md#what-leaves-your-machine-and-to-whom). Your pages have no part in that.

## Only the pages you open

`--allow-domains-docs-only` checks the pages the session opens, and lets those pages load what they want from anywhere. It keeps an agent on your site. It doesn't keep data in.

Next: [hand the agent your browser](your-browser.md), with a list like this one.
