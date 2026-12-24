# Mock the server

See how your page behaves when an API fails, is slow or sends something odd, without touching the server.

## Fail a request

<!-- run -->
<!-- run: navigera -s shop start -->
```console
$ navigera -s shop route "*/api/products*" --status 500
{"action":"fulfill 500","route":"*/api/products*"}
$ navigera -s shop goto localhost:3000/shop
note: the page threw Uncaught (in promise) SyntaxError: Unexpected end of JSON input; `errors` lists them
{"title":"Shop — Acme Supply"}
$ navigera -s shop ax --grep "products"
page "Shop — Acme Supply" http://localhost:3000/shop
2 lines with "products", under their containers:
- main:
  - searchbox "Search products" [ref=2]
  - status: Loading products…
```

Here is a real finding: when its API fails, this shop says "Loading" and never stops.

The pattern covers the whole address, and `*` stands for anything. `--abort` in place of `--status` fails the request as a broken connection would.

## Send your own answer

```console
$ navigera -s shop route "*/api/products*" --status 200 --content-type application/json --body '{"items": [], "total": 0}'
{"action":"fulfill 200","route":"*/api/products*"}
$ navigera -s shop reload
ok
$ navigera -s shop ax --grep "products"
page "Shop — Acme Supply" http://localhost:3000/shop
2 lines with "products", under their containers:
- main:
  - searchbox "Search products" [ref=125]
  - status: No products match.
```

For a longer answer, use `--body-file answer.json`.

## Change the real answer

`--modify` lets the request reach your server and changes what comes back:

<!-- run: navigera -s shop unroute -->
```console
$ navigera -s shop route "*/api/products*" --modify --replace "Nickel Hinge" "A product with a very long name that has to wrap"
{"action":"modify (0 headers, 1 replacements)","route":"*/api/products*"}
$ navigera -s shop reload
ok
$ navigera -s shop get text --selector "article h3"
A product with a very long name that has to wrap
```

## Record once, replay offline

Save every request of a session, then answer from that recording:

<!-- run: navigera -s shop unroute -->
<!-- run: navigera -s shop network --clear -->
<!-- run: navigera -s shop reload -->
<!-- run: navigera -s shop ax -->
```console
$ navigera -s shop network --har shop.har
{"entries":2,"har":"/home/you/project/shop.har"}
$ navigera -s shop route "*/api/*" --har shop.har
{"action":"har (2 entries, 0 replayed; others abort)","route":"*/api/*"}
$ navigera -s shop reload
ok
$ navigera -s shop route
*/api/* -> har (2 entries, 1 replayed; others abort) (1 hits)
```

The page now gets its data from the file. A request that isn't in the recording fails, unless you add `--not-found continue`.

## Move the clock

Some things only happen later: a session that times out, a sale that ends at midnight. Set the page's time and move it on yourself:

<!-- run: navigera -s shop unroute -->
```console
$ navigera -s shop clock install --time "2027-01-01T23:59:00" --paused
{"now":1798847940000,"paused":true,"time":"2027-01-01T23:59:00.000Z","timers":0}
$ navigera -s shop clock run-for 2m
{"fired":0,"now":1798848060000,"paused":true,"time":"2027-01-02T00:01:00.000Z","timers":0}
```

Every timer that comes due on the way fires. See [`clock`](../reference/commands-emulate.md#clock).

## Remove the rules

`route` alone lists your rules, and `unroute` removes them. They last until then, or until the session ends.

Next: [limit where a session can go](allow-domains.md), so that a test never reaches the live site.
