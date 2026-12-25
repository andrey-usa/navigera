# Sign-ins and requests

Commands for what the browser keeps about you (cookies, storage, passkeys) and for the requests it sends.

## state

Saves a session's sign-in to a file, and loads it into another session.

<!-- run -->
<!-- run: navigera -s shop start -->
<!-- run: navigera -s shop goto localhost:3000/login -->
<!-- run: navigera -s shop fill --label Email demo@acme.test -->
<!-- run: navigera -s shop fill --label Password hunter2 -->
<!-- run: navigera -s shop press Enter -->
```console
$ navigera -s shop state save shop.json
{"cookies":1,"origins":0,"saved":"/home/you/project/shop.json"}
$ navigera -s other start
{"session":"other"}
$ navigera -s other state load shop.json
{"cookies":1,"loaded":"/home/you/project/shop.json","origins":0}
$ navigera -s other goto localhost:3000/account
{"title":"Your orders — Acme Supply"}
```

The file holds every cookie, the localStorage of every site the session has been on, and any [passkeys](#passkey). It is the same storage-state format Playwright uses, so each tool can read the other's.

With Lightpanda, or in your own browser (`--attach`), it has the localStorage of the open tabs only. If that leaves a site out, the answer names it under `left_out`.

Loading adds to what the session has. A cookie or a stored value with the same name is replaced, and the rest stays.

> [!WARNING]
> Whoever has this file is signed in as you. Don't commit it, and delete it when you are done.

## cookies

Lists the cookies of the page you are on. A cookie that the page's own code can't read (HttpOnly) is usually the key to a sign-in, so its value stays hidden.

```console
$ navigera -s shop cookies
sid=(HttpOnly, hidden: the browser sends it with its own requests); domain=localhost; path=/; session; HttpOnly; SameSite=Lax
$ navigera -s shop cookies set theme dark
{"set":"theme"}
$ navigera -s shop cookies delete theme
{"deleted":"theme"}
```

`cookies clear` deletes all of this page's cookies.

| Option | What it does |
|---|---|
| `--all` | Every cookie in the session, not only this page's |
| `--values` | Shows the hidden values too |
| `--json` | JSON, with all values |

For a cookie you set:

| Option | What it sets |
|---|---|
| `--url <address>`, or `--domain <domain>` and `--path <path>` | Where it belongs. This page, if you leave it out |
| `--expires <time>` | When it ends, in Unix seconds |
| `--http-only`, `--secure`, `--same-site <Lax\|Strict\|None>` | The marks a server would put on it |

## storage

Reads and changes the page's localStorage. For sessionStorage, write `storage session`.

```console
$ navigera -s shop storage set tour done
true
$ navigera -s shop storage get tour
done
$ navigera -s shop storage remove tour
true
```

`storage get` without a name prints everything, and `storage clear` deletes it.

## totp

Prints the current code for a two-factor sign-in, as an authenticator app would. The secret comes from an environment variable, so it never shows up on the command line.

```sh
export SHOP_TOTP="otpauth://totp/Acme:ada?secret=…"
navigera -s shop fill --label "Authentication code" "$(navigera totp SHOP_TOTP)"
```

The variable holds the key that the site shows beside its QR code, or the whole `otpauth://` address. A code with less than 3 seconds left waits for the next one, so it is still good when the site checks it.

## passkey

Answers the page's passkey questions without a phone, a fingerprint or a security key. Turn it on before the page asks.

```console
$ navigera -s shop passkey on
{"kept":0,"passkeys":"on","transport":"internal","user_verification":true}
$ navigera -s shop passkey list
{"passkeys":[]}
```

From then on, a page that creates a passkey gets one, and a page that asks for it is answered. `state save` keeps the passkeys, private keys included, for a later session. Chrome only.

| Write | What it does |
|---|---|
| `passkey on` | Acts as a laptop or phone with a fingerprint reader |
| `passkey on --authenticator usb` | Acts as a security key instead: `usb`, `nfc` or `ble`. `hybrid` is a phone nearby, `internal` the default |
| `--no-user-verification` | With `on`: no fingerprint or PIN |
| `--no-resident-key` | With `on`: the site has to name the passkey, so no sign-in without a user name |
| `passkey verify off` | The next fingerprint check fails, to test that case |
| `passkey list` | The passkeys it holds, without their private keys |
| `passkey load <file.json>` | Adds passkeys from a file |
| `passkey remove <id>`, `passkey clear` | Deletes one, or all |
| `passkey off` | Turns it off and forgets the passkeys |

## http

Sends one request with the browser's cookies, and your `set credentials` login for that site, outside the page. It reaches an API that the page's own code can't call, as the user who is signed in.

```console
$ navigera -s shop http http://localhost:3000/api/products/141
HTTP 200 · 1 ms · application/json · sent the browser's 1 cookie(s) for this URL
{"id": 141, "name": "Nickel Hinge", "category": "Mounting", "price": 34.19, "stock": 59, "rating": 4.1}
```

Cookies in the answer go into the browser, so signing in through an API signs the page in too.

```sh
navigera -s shop http POST https://api.example.com/hooks --json '{"url": "https://example.com/hook"}'
```

| Option | What it does |
|---|---|
| `GET`, `POST`, `PUT`, `PATCH`, `DELETE`, `HEAD` | The method, before the address. Without it: GET, or POST if you send something |
| `--json <body>` | Sends JSON |
| `--form <name=value>` | Sends a form field. Repeat it for more |
| `--body <text>` | Sends the text as it is |
| `--header 'Name: value'` | Adds a header, such as an API key. Repeat it for more |
| `--max <bytes>` | How much of the answer to print (16,384) |
| `--as-json` | Prints status, address, body and cookie names as JSON |
| `--insecure` | Accepts any certificate |

## route

Decides what happens to the page's requests: fail them, answer them yourself, or change the server's answer.

```console
$ navigera -s shop route "*/api/products*" --status 500
{"action":"fulfill 500","route":"*/api/products*"}
$ navigera -s shop route
*/api/products* -> fulfill 500 (0 hits)
$ navigera -s shop unroute
{"removed":1}
```

The pattern covers the whole address, and `*` stands for anything. `route` alone lists your rules and how often each was used.

| Option | What it does |
|---|---|
| `--abort` | Fails the request (the default) |
| `--status <n>` | Answers with this status |
| `--body <text>`, `--body-file <file>` | With `--status`: what the answer says |
| `--content-type <type>`, `--header 'Name: value'` | With `--status`: the answer's headers |
| `--modify` | Lets the request reach the server, then changes the answer |
| `--set-header 'Name: value'` | With `--modify`: sets a header. `'Name:'` removes it |
| `--replace <from> <to>` | With `--modify`: replaces text in the body |
| `--har <file>` | Answers from a recording made with [`network --har`](commands-read.md#network) |
| `--not-found continue` | With `--har`: lets requests that aren't in the recording go out. `abort`, the default, fails them |

[Mock the server](../guides/mock.md) shows each of these at work.

## unroute

Removes one rule, by its pattern, or all of them.

## webmcp-list and webmcp-call

Some pages offer tools of their own to agents. `webmcp-list` shows them and `webmcp-call` uses one. [Use a page's own tools](../guides/webmcp.md) explains when.

```sh
navigera -s trip webmcp-list
navigera -s trip webmcp-call search_flights --params '{"to": "LIS"}'
```

| Option | What it does |
|---|---|
| `--params <json>` | What the tool gets |
| `--confirm` | Needed for a tool that may change something, such as place an order |
| `--timeout-ms <n>` | How long to wait for its answer |
