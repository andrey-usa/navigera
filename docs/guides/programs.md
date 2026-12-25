# Drive a browser from a program

`navigera serve` keeps one browser on a pipe. Your program writes a command as one line of JSON and reads one line back.

Use it for hundreds of steps with no person or model in between. For anything an agent does step by step, [a session](../concepts/how-it-works.md) is simpler.

## Try it

<!-- run -->
```console
$ navigera serve <<'EOF'
{"id": 1, "op": "goto", "url": "localhost:3000/shop"}
{"id": 2, "op": "click", "role": "button", "name": "Add Nickel Hinge to cart"}
{"id": 3, "op": "text", "selector": "[role=status]"}
{"id": 4, "op": "quit"}
EOF
navigera: live session on pipe (engine=chrome); send JSON lines, {"op":"quit"} to exit
{"id":1,"ok":true,"result":{"tab":0,"tabs":1,"title":"Shop — Acme Supply","url":"http://localhost:3000/shop"},"elapsed_ms":43.831}
{"id":2,"ok":true,"result":{"tab":0,"tabs":1,"title":"Shop — Acme Supply","url":"http://localhost:3000/shop"},"elapsed_ms":360.913}
{"id":3,"ok":true,"result":"Showing 12 of 60 products","elapsed_ms":1.696}
{"id":4,"ok":true,"result":{"bye":true},"elapsed_ms":0.005}
```

The commands are the ones you know from the command line. `op` is the name, and each option is a field with the option's long name: `--timeout-ms 3000` becomes `"timeout_ms": 3000`.

## From Python

```python
import json
from subprocess import DEVNULL, PIPE, Popen

browser = Popen(
    ["navigera", "serve"], text=True, encoding="utf-8",
    stdin=PIPE, stdout=PIPE, stderr=DEVNULL)

def call(op, **fields):
    command = {"id": 1, "op": op, **fields}
    browser.stdin.write(json.dumps(command) + "\n")
    browser.stdin.flush()
    answer = json.loads(browser.stdout.readline())
    if not answer["ok"]:
        raise RuntimeError(answer["error"])
    return answer.get("result")

call("goto", url="https://example.com")
print(call("ax", format="text"))
call("quit")
```

## The rules

- One line in, one line out, in order. `id` comes back as you sent it.
- An answer has `"ok": true` and a `result`, or `"ok": false` and an `error`. After an error the browser stays open.
- `quit`, or closing the pipe, closes the browser.
- Read stderr or throw it away. If it fills up, the program stops.
- Give each read a timeout, and read the output as UTF-8.

`ax` returns a flat JSON list here. Ask for `"format": "text"` to get the outline.

## Several commands on one line

A line can hold a list of commands. Each gets its own answer line, and a failure doesn't stop the rest:

```json
[{"id": 1, "op": "goto", "url": "example.com"}, {"id": 2, "op": "title"}]
```

This also helps in PowerShell, where `echo` can't send several lines.

## Reach a running session

A session's socket speaks the same language, for one connection at a time. `start --output json` prints where the socket is.

Next: [mock the server](mock.md), so your program's test gives the same result every time.
