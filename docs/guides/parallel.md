# Run several agents

Run many sessions at once without starting a browser for each. Give every agent a session name of its own, and they stay out of each other's way.

<!-- run -->
```console
$ navigera -s ada start
{"session":"ada"}
$ navigera -s ben start
{"session":"ben"}
$ navigera -s ada goto localhost:3000/shop
{"title":"Shop — Acme Supply"}
$ navigera -s ben goto localhost:3000/docs
{"title":"Docs — Acme Supply"}
$ navigera --pretty sessions
{
  "memory_mib": 217.2,
  "sessions": [
    {
      "age_s": 0,
      "browser": "shared (2 sessions)",
      "idle_s": 0,
      "memory_mib": 1.6,
      "name": "ada",
      "pid": 22880,
      "state": "ready",
      "url": "http://localhost:3000/shop"
    },
    {
      "age_s": 0,
      "browser": "shared (2 sessions)",
      "idle_s": 0,
      "memory_mib": 1.8,
      "name": "ben",
      "pid": 22996,
      "state": "ready",
      "url": "http://localhost:3000/docs"
    }
  ],
  "shared_browsers": [
    {
      "memory_mib": 213.8,
      "pid": 22883,
      "socket": "/home/you/run/navigera/browser-ded4f76a925aaa8f.sock"
    }
  ]
}
```

Both sessions use one browser. Their tabs, cookies, storage and downloads are separate, so `ada` can be signed in while `ben` is not.

## One name for each agent

A session name is one browser tab set, whoever uses it. If two agents use the same name, one moves the page while the other reads it. navigera notices and adds a note, but the fix is a second name.

When your agent runs in many shells at once, make the name from something that differs:

```sh
export NAVIGERA_SESSION="agent-$TASK_ID"
navigera start
```

With the variable set, you can leave `-s` out of every command.

## Clean up after them

A session that nobody uses ends by itself after 10 minutes. To end it with the agent that started it, name the agent's process:

```sh
navigera -s ada start --parent "$AGENT_PID"
```

To see what is still running and end what is idle:

```console
$ navigera sessions --clean --idle 0
{"freed_mib":217.4,"memory_mib":0.0,"quit":["ada","ben"],"removed":[],"sessions":[],"shared_browsers":[]}
```

## When to give a session its own browser

Sharing is right for most work. `start --own-browser` is for the exceptions:

- one page is so heavy that it slows the others;
- you want to measure one session's memory;
- a crash in one must not touch the rest.

Sessions with other Chrome flags, with `--natural` or with a visible window get another browser on their own.
