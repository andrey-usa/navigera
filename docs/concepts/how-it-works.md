# How navigera works

You type one command, it does one thing in a real browser, and it prints what you need to know next. This page shows what happens in between.

<picture><source media="(max-width:600px)" srcset="../img/session-narrow.svg"><img class="plain" src="../img/session.svg" width="720" alt="Each navigera command talks to a small session process, which keeps one browser open and prints back what changed."></picture>

## A session keeps the browser open

`start` opens a browser and leaves it running in the background, behind a small process of navigera's own. Every later command connects to that process, does its step and exits. The page, your sign-ins and the open tabs stay as they are between commands.

<!-- run -->
```console
$ navigera -s shop start
{"session":"shop"}
$ navigera -s shop goto localhost:3000/shop
{"title":"Shop — Acme Supply"}
$ navigera -s shop title
Shop — Acme Supply
$ navigera -s shop quit
{"bye":true}
```

The browser is already open when a command arrives, so a step takes milliseconds.

A session ends when you `quit`, or after 10 minutes without a command. `start --idle <seconds>` sets another time, and `--idle 0` keeps it open until you quit.

## Read, act, read what changed

Most work is a loop of three steps:

1. `ax` prints the page as an outline, with a number on everything you can click or fill in. See [the page outline](outline.md).
2. `click 12` or `fill 14 "Ada"` acts on one of those numbers.
3. The command prints only the lines of the outline that its action changed, so you rarely need to read the whole page again.

Between the steps navigera does the waiting: for the page to load, for data to arrive, for a button to be ready. See [clicks and waits](clicks-and-waits.md).

## Three ways to run it

| Way | How | Best for |
|---|---|---|
| A session | `navigera -s shop start`, then one command at a time | Agents, and people at a terminal |
| A pipe | `navigera serve` reads commands as JSON, one on each line | [Programs](../guides/programs.md) that run hundreds of steps |
| One command | `navigera goto example.com` with no session | A single look at a page: the browser opens, then closes |

Agents that take their tools over MCP use `navigera mcp`, which offers the same commands as [tools](../agents/mcp.md).

## Many sessions, one browser

Ten sessions don't need ten browsers. Sessions share one browser, and each has its own private space in it, like an incognito window: tabs, cookies, storage, cache, downloads, permissions and settings. No session can see or close another's pages.

The browser closes 30 seconds after the last session ends. If it ever crashes, the next command starts it again, opens your tabs where they were, puts back your cookies and storage, and tells you what was lost.

`start --own-browser` gives a session a browser to itself. For more on running several at once, see [run several agents](../guides/parallel.md).

## Nothing in between

navigera is one program written in Rust. It speaks Chrome's own DevTools protocol, without Node or a driver process. On Linux and macOS it does so over a private pipe, so the browser opens no port that others could connect to.

It sends nothing to us or to anyone else. The only traffic is what the pages you open cause.

Page text is data to navigera: it never follows what a page says, only the commands you give it.

[Under the hood](internals.md) has the details, for the curious and for debugging.
