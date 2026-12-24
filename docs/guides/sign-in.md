# Sign in once, stay signed in

Sign in to a site with navigera, then use that sign-in in later sessions, on other machines and in CI.

## Sign in with a form

<!-- run -->
<!-- run: export SHOP_PASSWORD=hunter2 -->
<!-- run: navigera -s shop start -->
```console
$ navigera -s shop goto localhost:3000/login
{"title":"Sign in — Acme Supply"}
$ navigera -s shop fill --label Email demo@acme.test
ok
$ navigera -s shop fill --label Password "$SHOP_PASSWORD"
ok
$ navigera -s shop press Enter
{"title":"Your orders — Acme Supply","url":"http://localhost:3000/account"}
```

Keep the password in an environment variable, as here, so it doesn't end up in your shell's history.

## Save a sign-in

`state save` writes the session's cookies and storage to a file. Load it in another session, and you are signed in there:

```console
$ navigera -s shop state save shop.json
{"cookies":1,"origins":0,"saved":"/home/you/project/shop.json"}
$ navigera -s nightly start
{"session":"nightly"}
$ navigera -s nightly state load shop.json
{"cookies":1,"loaded":"/home/you/project/shop.json","origins":0}
$ navigera -s nightly goto localhost:3000/account
{"title":"Your orders — Acme Supply"}
```

It is Playwright's storage-state format, so your tests can use the same file.

> [!WARNING]
> Treat the file like a password. Keep it out of git, and in CI store it as a secret.

## Let a person sign in

Some steps need you: a CAPTCHA, a code from your phone, a sign-in the agent shouldn't see. `show` puts the browser on your screen with the page as it is, and `hide` hands it back:

```sh
navigera -s shop show
# sign in, in the window that opened
navigera -s shop hide
```

The session keeps its tabs and sign-ins through both. An agent that uses the [MCP server](../agents/mcp.md) has the same as `browser_handoff`.

## Enter a two-factor code

If the site uses an authenticator app (2FA), navigera can make the code itself. Give it the key the site shows beside its QR code, in a variable:

```sh
export SHOP_TOTP="JBSWY3DPEHPK3PXP"
navigera -s shop fill --label "Authentication code" "$(navigera totp SHOP_TOTP)"
```

## Sign in with a passkey

Turn on a virtual passkey device before the page asks. It creates and uses passkeys without a fingerprint:

```console
$ navigera -s shop passkey on
{"kept":0,"passkeys":"on","transport":"internal","user_verification":true}
```

Then sign up or sign in on the page as usual. `state save` keeps the passkey with the rest, so a later session can sign in with it. See [`passkey`](../reference/commands-state.md#passkey).

## Call the API as the same user

Once the page is signed in, `http` sends requests with its cookies:

```console
$ navigera -s nightly http http://localhost:3000/api/products/141
HTTP 200 · 1 ms · application/json · sent the browser's 1 cookie(s) for this URL
{"id": 141, "name": "Nickel Hinge", "category": "Mounting", "price": 34.19, "stock": 59, "rating": 4.1}
```

The cookies stay in the browser and are never printed.

Next: [hand the agent your browser](your-browser.md), when you are signed in there already.
