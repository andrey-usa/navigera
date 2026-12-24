# The skill

A short guide that teaches your agent the commands. It's part of navigera, so it always matches the version you have.

## Install it

Run the line for your agent in your project's folder:

| Agent | Command | Where it goes |
|---|---|---|
| Codex, Gemini CLI, Cline, Kilo and others | `navigera install-skill` | `.agents/skills` |
| Claude Code | `navigera install-skill --claude` | `.claude/skills` |
| Continue | `navigera install-skill --continue` | `.continue/skills` |

Add `--global` to install it for all your projects.

<!-- run -->
```console
$ navigera install-skill
{"installed":".agents/skills/navigera/SKILL.md"}
```

Run it again after you update navigera.

### As a Claude Code plugin

```text
/plugin install navigera --marketplace andrey-usa/navigera
```

The plugin adds the same skill to every session. If the navigera program is missing, its first step installs it.

## Then ask for what you want

You don't need to name any command. Say what you want done in a browser:

> Open the shop on localhost:3000, order the cheapest hinge, and check that the confirmation shows the right total.

## What's in it

The agent loads one short page first, and opens the others only when a task needs them:

| File | What it covers |
|---|---|
| [SKILL.md](../../skills/navigera/SKILL.md) | The everyday loop: open, read, act |
| [acting.md](../../skills/navigera/references/acting.md) | Forms, menus, files, and naming an element |
| [reading.md](../../skills/navigera/references/reading.md) | Long pages, text, tables and values |
| [inspecting.md](../../skills/navigera/references/inspecting.md) | Requests, errors, phones, speed |
| [sessions.md](../../skills/navigera/references/sessions.md) | Several sessions, tabs, sign-ins |
| [electron.md](../../skills/navigera/references/electron.md) | Desktop apps |
| [setup.md](../../skills/navigera/references/setup.md) | Windows and quoting |
| [troubleshooting.md](../../skills/navigera/references/troubleshooting.md) | What to do about an error |

`navigera skill` prints the first page in your terminal.
