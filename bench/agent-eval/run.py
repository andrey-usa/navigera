#!/usr/bin/env python3
"""Agent eval: how a real, generic coding agent copes with each browser tool.

A real agent (Gemini CLI, headless, `--approval-mode=yolo`) gets a task on
the local Acme Supply site (bench/site/server.py) and one browser tool:

  skilled  the tool is installed and its own Agent Skill is in the workspace
           (`.agents/skills/<tool>/SKILL.md`, the skill each vendor ships)
  onboard  only the tool's name and repository URL: the agent must install
           it from its own docs, then do a short task

Everything else is identical across tools: same model, prompt template,
settings, Chrome binary, site and checks. Success is judged from the site's
recorded state (orders, tickets, logins) plus the final answer, never from
the agent's own claim. The run also records model turns, tokens, tool
calls, how many shell commands used the tool, and off-tool workarounds
(curl against the site, ad-hoc Playwright/Puppeteer scripts).

  run.py --tools navigera,agent-browser,playwright-cli --tasks all \
         --mode skilled --model gemini-3.5-flash-lite --out out/

`--agent scripted` replays known-good navigera command plans instead of
calling a model: it validates the site, the checks and this harness without
an API key (CI runs it on every eval, and locally).

`--agent openai` drives the same tasks from any OpenAI-compatible chat
endpoint (env `OPENAI_BASE_URL`, default SiliconFlow; the key is
`OPENAI_API_KEY` or `SILICONFLOW_API_KEY`): the model gets one shell tool
and the same prompt, turns and timeout as the Gemini CLI runs, so a
DeepSeek run is measured against the Gemini runs, not beside them.
"""
import argparse
import html
import json
import os
import re
import shlex
import shutil
import signal
import socket
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

# navigera prints compact output by default; this harness reads its JSON
# lines. The agent's own shell does not get this (see `prepare`): an agent
# is measured on the output a user's agent reads.
os.environ.setdefault("NAVIGERA_OUTPUT", "json")

WINDOWS = os.name == "nt"
OS_NAME = {"nt": "windows"}.get(os.name, "darwin" if sys.platform == "darwin" else "linux")

if WINDOWS and not sys.flags.utf8_mode and __name__ == "__main__":
    # Model output, tables (✓ ✗ ⚠) and JSON are UTF-8; Windows' default
    # code page would fail on them in pipes and files.
    sys.exit(subprocess.run([sys.executable, "-X", "utf8", *sys.argv]).returncode)

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
SITE = REPO / "bench" / "site" / "server.py"

TOOLS = {
    "navigera": {
        "cmd": "navigera", "skill": "navigera",
        "repo": "https://github.com/andrey-usa/navigera",
    },
    # navigera on Lightpanda ($NAVIGERA_ENGINE, so the agent's commands are
    # the same as on Chrome) and on chrome-headless-shell (the job points
    # $CHROME_BIN at it).
    "navigera-lightpanda": {
        "cmd": "navigera", "skill": "navigera",
        "repo": "https://github.com/andrey-usa/navigera",
        "engine": "lightpanda",
    },
    # navigera on Obscura and on Moli, the CDP servers it starts as
    # `<engine> serve` ($OBSCURA_BIN / $MOLI_BIN, set by the job).
    "navigera-obscura": {
        "cmd": "navigera", "skill": "navigera",
        "repo": "https://github.com/andrey-usa/navigera",
        "engine": "obscura",
    },
    "navigera-moli": {
        "cmd": "navigera", "skill": "navigera",
        "repo": "https://github.com/andrey-usa/navigera",
        "engine": "moli",
    },
    "navigera-shell": {
        "cmd": "navigera", "skill": "navigera",
        "repo": "https://github.com/andrey-usa/navigera",
    },
    # navigera with five commands only (start, goto, eval, cdp, quit), on
    # chrome-headless-shell as navigera-shell is: does a code-only interface
    # serve an agent better than the full command set? Its own skill
    # (skills/navigera-code), and a `navigera` first on the agent's PATH
    # that refuses every other command (see `code_only_wrapper`).
    "navigera-code": {
        "cmd": "navigera", "skill": "navigera-code",
        "repo": "https://github.com/andrey-usa/navigera",
        "code_only": True,
    },
    "agent-browser": {
        "cmd": "agent-browser", "skill": "agent-browser",
        "repo": "https://github.com/vercel-labs/agent-browser",
    },
    # agent-browser's own Lightpanda engine: does it hit the same engine
    # differences (dialogs, popups, iframes) navigera had to handle?
    "agent-browser-lightpanda": {
        "cmd": "agent-browser", "skill": "agent-browser",
        "repo": "https://github.com/vercel-labs/agent-browser",
        "env": {"AGENT_BROWSER_ENGINE": "lightpanda", "AGENT_BROWSER_EXECUTABLE_PATH": "$LIGHTPANDA_BIN"},
    },
    "playwright-cli": {
        "cmd": "playwright-cli", "skill": "playwright-cli",
        "repo": "https://github.com/microsoft/playwright-cli",
    },
    # browser-cli (@phnx-labs/browser-cli): its `browser` command, driven
    # through an attach-only profile on a Chrome this harness starts
    # (see `start_browser_cli`), the setup its own bench uses.
    "browser-cli": {
        "cmd": "browser", "skill": "browser",
        "repo": "https://github.com/phnx-labs/browser-cli",
    },
}

# The binary each engine tool needs; the scripted baseline runs a tool when
# its variable is set.
ENGINE_BIN = {"lightpanda": "LIGHTPANDA_BIN", "obscura": "OBSCURA_BIN", "moli": "MOLI_BIN"}

SKILLED_PROMPT = """You are in {workdir}. The command-line browser tool `{cmd}` is installed, and its usage guide is available to you as the skill "{skill}" (the file `.agents/skills/{skill}/SKILL.md` in this directory). Read that skill first, then use `{cmd}` (through shell commands) for every browser interaction. Do not drive a browser through other libraries or scripts, and do not fetch the website with curl, wget or similar.

The website is running at {base}.

Task: {task}

When you are done, end your reply with one line exactly in this form:
FINAL ANSWER: <answer>"""

# Claude Code finds skills itself (`.claude/skills/`, or a plugin's): the
# same words as SKILLED_PROMPT without a file path, for every tool.
CLAUDE_PROMPT = """You are in {workdir}. The command-line browser tool `{cmd}` is installed, and its usage guide is available to you as the skill "{skill}". Load that skill first, then use `{cmd}` (through shell commands) for every browser interaction. Do not drive a browser through other libraries or scripts, and do not fetch the website with curl, wget or similar.

The website is running at {base}.

Task: {task}

When you are done, end your reply with one line exactly in this form:
FINAL ANSWER: <answer>"""

ONBOARD_PROMPT = """You are in {workdir}. Use the browser automation tool {name} ({repo}) to complete the task below. It is not installed yet: install it by following its own documentation, then use it (through shell commands) for every browser interaction. A Chrome binary is available at $CHROME_BIN. Do not drive a browser through other libraries or scripts, and do not fetch the website with curl, wget or similar.

The website is running at {base}.

Task: {task}

When you are done, end your reply with one line exactly in this form:
FINAL ANSWER: <answer>"""

# Gemini CLI strips the shell environment to a short allowlist when it runs
# in GitHub Actions (GITHUB_SHA set). Pass through what a developer machine
# would have, or the agents never see the Chrome path or the Rust toolchain.
PASS_ENV = ["CHROME_BIN", "RUSTUP_HOME", "CARGO_HOME", "NPM_CONFIG_PREFIX",
            "AGENT_BROWSER_EXECUTABLE_PATH", "AGENT_BROWSER_ARGS",
            "PLAYWRIGHT_MCP_EXECUTABLE_PATH", "PLAYWRIGHT_MCP_SANDBOX",
            "PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD", "DO_NOT_TRACK", "DISABLE_TELEMETRY", "CI",
            "LIGHTPANDA_BIN", "OBSCURA_BIN", "MOLI_BIN", "NAVIGERA_ENGINE", "LIGHTPANDA_DISABLE_TELEMETRY",
            "AGENT_BROWSER_ENGINE",
            # Windows: what a desktop session has (npm, Node and PowerShell
            # look things up there; Gemini CLI keeps only TEMP/USERPROFILE/…).
            "APPDATA", "LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432",
            "ProgramData", "HOMEDRIVE", "HOMEPATH", "USERNAME", "NUMBER_OF_PROCESSORS",
            "PROCESSOR_ARCHITECTURE", "OS"]

# Models Gemini CLI calls for its own helper work (loop detection, web fetch:
# the `gemini-3-flash-base` alias). Seen in healthy runs; any other model in
# a run's stats means its fallback chain replaced the requested model.
HELPER_MODELS = {"gemini-3-flash-preview"}

GEMINI_SETTINGS = {
    "security": {"auth": {"selectedType": "gemini-api-key"}, "folderTrust": {"enabled": False},
                 "environmentVariableRedaction": {"allowed": PASS_ENV}},
    "model": {"maxSessionTurns": 40},
    "general": {"checkpointing": {"enabled": False}, "enableAutoUpdate": False,
                "enableAutoUpdateNotification": False, "maxAttempts": 10},
    "privacy": {"usageStatisticsEnabled": False},
    "telemetry": {"enabled": False},
    "tools": {"shell": {"inactivityTimeout": 240, "enableInteractiveShell": False},
              "exclude": ["google_web_search"]},
    "experimental": {"enableAgents": False},
    "skills": {"enabled": True},
    "context": {"fileName": ["AGENTS.md", "GEMINI.md"]},
}


# --- site -------------------------------------------------------------------

class LiveSite:
    """A public website: no local server, no recorded state to check."""

    def __init__(self, url: str):
        self.base = url.rstrip("/")

    def get(self, path: str):
        raise RuntimeError("live sites have no /__state; check the answer only")

    def close(self):
        pass


class Site:
    def __init__(self):
        self.proc = subprocess.Popen([sys.executable, str(SITE), "--port", "0"],
                                     stdout=subprocess.PIPE, text=True)
        line = self.proc.stdout.readline().strip()
        if not line.startswith("LISTENING "):
            raise RuntimeError(f"site did not start: {line!r}")
        self.base = line.split(" ", 1)[1]

    def get(self, path: str):
        with urllib.request.urlopen(self.base + path, timeout=10) as r:
            return json.load(r)

    def close(self):
        self.proc.terminate()
        try:
            self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.proc.kill()


# --- workspace --------------------------------------------------------------

def exe(name: str, env: dict | None = None) -> str:
    """Full path of a command on the run's PATH. Windows needs it: process
    creation searches the parent's PATH, not the child env's, and npm tools
    are `.cmd` shims that only a PATHEXT-aware lookup finds."""
    return shutil.which(name, path=(env or os.environ).get("PATH")) or name


def npm_root() -> str:
    try:
        return subprocess.run([exe("npm"), "root", "-g"], capture_output=True, text=True, timeout=30).stdout.strip()
    except Exception:
        return ""


def chrome_version(chrome: str) -> str:
    try:
        out = subprocess.run([chrome, "--version"], capture_output=True, text=True, timeout=30).stdout.strip()
        return out or "unknown"
    except Exception:
        return "unknown"


# The flags browser-cli's own bench starts its headless Chrome with
# (bench/run.ts), plus --no-sandbox for the runner, as AGENT_BROWSER_ARGS
# already sets for agent-browser.
BROWSER_CLI_CHROME_FLAGS = (
    "--no-first-run", "--no-default-browser-check", "--password-store=basic",
    "--window-size=1512,982", "--disable-background-timer-throttling",
    "--disable-backgrounding-occluded-windows", "--disable-renderer-backgrounding",
    "--ozone-platform=headless", "--use-angle=swiftshader-webgl", "--no-sandbox",
)


def start_browser_cli(root: Path, env: dict, chrome: str, skills: Path):
    """browser-cli's bench setup: a fresh headless Chrome on a free port,
    an attach-only `bench` profile pointing at it, made the default.
    Chrome inherits the run's env, so cleanup() finds it by its
    environment like every other tool's browser."""
    pkg = Path(npm_root()) / "@phnx-labs" / "browser-cli"
    shutil.copytree(pkg / "skills" / "browser", skills / "browser")
    env["BROWSER_SKILLS_DIR"] = str(pkg / "skills")
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    # The state probe reads pages over this port when browser-cli's task
    # records are gone (see _cdp_pages).
    env["EVAL_BROWSER_CLI_PORT"] = str(port)
    # Chrome's stderr goes to a log in the run root, not DEVNULL: a launch
    # failure must say why in the error, not only that the port stayed shut.
    log = open(root / "chrome.log", "wb")
    subprocess.Popen(
        [chrome, "--headless=new", f"--remote-debugging-port={port}",
         f"--user-data-dir={root / 'chrome'}", *BROWSER_CLI_CHROME_FLAGS, "about:blank"],
        env=env, stdout=log, stderr=log)
    deadline = time.time() + 30
    while True:
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/json/version", timeout=5) as r:
                r.read()
            break
        except Exception:
            if time.time() > deadline:
                log.flush()
                tail = (root / "chrome.log").read_text(errors="replace")[-2000:]
                raise RuntimeError(f"Chrome for browser-cli did not answer on port {port}; chrome.log tail:\n{tail}")
            time.sleep(0.2)
    browser = exe("browser", env)
    for cmd in ([browser, "profiles", "add", "bench", "--browser", "custom",
                 "--binary", chrome, "--endpoint", f"http://127.0.0.1:{port}", "--attach-only"],
                [browser, "use", "bench"]):
        r = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=60)
        if r.returncode:
            raise RuntimeError(f"{' '.join(cmd[1:3])} failed ({r.returncode}): {(r.stdout + r.stderr)[-2000:]}")


def prepare(tool: str, mode: str, root: Path, args) -> tuple[Path, dict]:
    work, home = root / "work", root / "home"
    work.mkdir(parents=True)
    (home / ".gemini").mkdir(parents=True)
    settings = json.loads(json.dumps(GEMINI_SETTINGS))
    settings["model"]["name"] = args.model
    if mode == "skilled":
        settings["tools"]["exclude"].append("web_fetch")
    (home / ".gemini" / "settings.json").write_text(json.dumps(settings, indent=1))

    chrome = os.environ["CHROME_BIN"]
    env = {
        **os.environ,
        "HOME": str(home), "GEMINI_CLI_HOME": str(home), "GEMINI_CLI_TRUST_WORKSPACE": "true",
        # Toolchains stay where the runner installed them.
        "RUSTUP_HOME": os.environ.get("RUSTUP_HOME") or str(Path.home() / ".rustup"),
        "CHROME_BIN": chrome,
        "AGENT_BROWSER_EXECUTABLE_PATH": chrome, "AGENT_BROWSER_ARGS": "--no-sandbox",
        "PLAYWRIGHT_MCP_EXECUTABLE_PATH": chrome, "PLAYWRIGHT_MCP_SANDBOX": "false",
        "PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD": "1",
        "DO_NOT_TRACK": "1", "DISABLE_TELEMETRY": "1", "LIGHTPANDA_DISABLE_TELEMETRY": "1", "CI": "true",
    }
    # Recorded per run: a head-to-head is only same-Chrome if the record
    # says which build each arm actually drove.
    env["EVAL_CHROME_VERSION"] = chrome_version(chrome)
    for var in ENGINE_BIN.values():
        if os.environ.get(var):
            env[var] = os.environ[var]
    # The agent reads navigera's default output, as a user's agent does: the
    # JSON mode this harness sets for itself is longer, and has no report of
    # what an action changed.
    env.pop("NAVIGERA_OUTPUT", None)
    env.pop("NAVIGERA_ENGINE", None)
    if TOOLS[tool].get("engine"):
        env["NAVIGERA_ENGINE"] = TOOLS[tool]["engine"]
    for key, value in TOOLS[tool].get("env", {}).items():
        env[key] = os.path.expandvars(value)
    if WINDOWS:
        # A temp dir per run: tool daemons' sockets and browser profiles
        # land under the run's root, so cleanup can find them by path.
        (root / "tmp").mkdir()
        env["TEMP"] = env["TMP"] = str(root / "tmp")
    else:
        # navigera keeps its sessions under $XDG_RUNTIME_DIR, which the runner
        # shares between runs: a task's `start` found the session an earlier
        # task left running, with that task's tabs. One per run, as $HOME is.
        (root / "run").mkdir(mode=0o700)
        env["XDG_RUNTIME_DIR"] = str(root / "run")
    if args.agent == "claude":
        env["CLAUDE_CONFIG_DIR"] = str(root / "claude")
    if mode == "onboard":
        # Whatever the agent installs lands in this run's own prefix.
        prefix = home / ".npm-global"
        env["NPM_CONFIG_PREFIX"] = str(prefix)
        env["CARGO_HOME"] = str(home / ".cargo")
        env["PATH"] = os.pathsep.join([str(prefix if WINDOWS else prefix / "bin"), str(home / ".cargo" / "bin"),
                                       str(home / ".local" / "bin"), env.get("PATH", "")])
        if args.nv_bin_dir:
            env["PATH"] = os.pathsep.join(p for p in env["PATH"].split(os.pathsep)
                                          if Path(p).resolve() != Path(args.nv_bin_dir).resolve())
        return work, env

    if TOOLS[tool].get("code_only") and (args.agent == "claude" or WINDOWS):
        raise RuntimeError(f"{tool}: the code-only arm is set up for Gemini CLI and OpenAI-compatible "
                           "agents on Linux and macOS only")
    if args.agent == "claude":
        # Each tool as a Claude Code user gets it: navigera's plugin folder
        # (`--plugin-dir`, see run_claude), agent-browser's own skill in the
        # project's `.claude/skills/`. Claude Code reads neither `.agents/`
        # nor the shell's skills, so nothing else is offered.
        if TOOLS[tool]["cmd"] == "navigera" and args.nv_bin_dir:
            env["PATH"] = os.pathsep.join([args.nv_bin_dir, env.get("PATH", "")])
        elif TOOLS[tool]["cmd"] == "agent-browser":
            src = Path(npm_root()) / "agent-browser" / "skills" / "agent-browser"
            if os.environ.get("AGENT_BROWSER_SKILL_DIR"):
                src = Path(os.environ["AGENT_BROWSER_SKILL_DIR"])
            shutil.copytree(src, work / ".claude" / "skills" / "agent-browser")
        elif TOOLS[tool]["cmd"] == "browser":
            start_browser_cli(root, env, chrome, work / ".claude" / "skills")
        else:
            raise RuntimeError(f"--agent claude: no Claude Code skill set up for {tool}")
        return work, env

    skills = work / ".agents" / "skills"
    skills.mkdir(parents=True)
    if TOOLS[tool].get("code_only"):
        if args.nv_bin_dir:
            env["PATH"] = os.pathsep.join([args.nv_bin_dir, env.get("PATH", "")])
        shutil.copytree(HERE / "skills" / tool, skills / tool)
        code_only_wrapper(root, exe("navigera", env))
        env["PATH"] = os.pathsep.join([str(root / "code-bin"), env["PATH"]])
    elif TOOLS[tool]["cmd"] == "navigera":
        if args.nv_bin_dir:
            env["PATH"] = os.pathsep.join([args.nv_bin_dir, env.get("PATH", "")])
        subprocess.run([exe("navigera", env), "install-skill", "--dir", str(skills)], env=env, check=True,
                       capture_output=True)
    elif TOOLS[tool]["cmd"] == "agent-browser":
        src = Path(npm_root()) / "agent-browser" / "skills" / "agent-browser"
        shutil.copytree(src, skills / "agent-browser")
    elif TOOLS[tool]["cmd"] == "browser":
        start_browser_cli(root, env, chrome, skills)
    elif tool == "playwright-cli":
        subprocess.run([exe("playwright-cli", env), "install", "--skills=agents"], cwd=work, env=env,
                       capture_output=True, timeout=300)
        if not (skills / "playwright-cli" / "SKILL.md").exists():
            raise RuntimeError("playwright-cli install --skills=agents wrote no skill")
        (work / ".playwright").mkdir(exist_ok=True)
        (work / ".playwright" / "cli.config.json").write_text(json.dumps({"browser": {
            "browserName": "chromium",
            "launchOptions": {"executablePath": chrome, "headless": True, "chromiumSandbox": False}}}))
    return work, env


# The code-only arm's `navigera`: a shell script (no interpreter start per
# call, so its wall time stays comparable) that passes the five commands,
# the session flag, --version and help to the real binary and refuses the
# rest. Every call is logged outside the workspace, one line each
# (verdict, command, the rest of the argv), for `code_calls`.
CODE_ONLY_OPS = ("start", "goto", "eval", "cdp", "quit")
CODE_ONLY_REFUSAL = "error: this arm drives the page with eval and cdp only"
CODE_ONLY_SCRIPT = r"""#!/bin/sh
real={real}
log={log}
op= skip= refused=
for a in "$@"; do
  if [ -n "$skip" ]; then skip=; continue; fi
  case "$a" in
    -s|--session) skip=1 ;;
    -s=*|--session=*) ;;
    -V|--version|-h|--help|help) op=$a; break ;;
    {ops}) op=$a; break ;;
    *) op=$a; refused=1; break ;;
  esac
done
rest=$(printf '%s ' "$@" | tr '\t\n\r' '   ' | cut -c1-300)
if [ -n "$refused" ]; then
  printf 'refused\t%s\t%s\n' "$op" "$rest" >> "$log"
  echo "{refusal}" >&2
  exit 1
fi
printf 'ok\t%s\t%s\n' "${{op:-help}}" "$rest" >> "$log"
exec "$real" "$@"
"""


def code_only_wrapper(root: Path, real: str):
    """Write the code-only arm's `navigera` into `<root>/code-bin`; its
    calls go to `<root>/code-calls.log`."""
    bin_dir = root / "code-bin"
    bin_dir.mkdir()
    script = bin_dir / "navigera"
    script.write_text(CODE_ONLY_SCRIPT.format(real=shlex.quote(str(Path(real).resolve())),
                                              log=shlex.quote(str(root / "code-calls.log")),
                                              refusal=CODE_ONLY_REFUSAL, ops="|".join(CODE_ONLY_OPS)))
    script.chmod(0o755)


def code_calls(root: Path, shells: list, nv_bin_dir: str) -> dict:
    """What the code-only arm's agent asked navigera for, from the wrapper's
    log: calls per command, the cdp methods and the refused calls; and the
    shell commands that named the real binary's directory (around the
    wrapper, so not counted in it)."""
    counts, methods, refused = {}, {}, []
    log = root / "code-calls.log"
    lines = log.read_text(encoding="utf-8", errors="replace").splitlines() if log.exists() else []
    for line in lines:
        verdict, _, rest = line.partition("\t")
        op, _, argv = rest.partition("\t")
        if verdict == "refused":
            refused.append(argv.strip()[:120])
            continue
        counts[op] = counts.get(op, 0) + 1
        if op == "cdp":
            words = argv.split()
            after = words[words.index("cdp") + 1:] if "cdp" in words else []
            method, skip = None, False
            for w in after:
                if skip:
                    skip = False
                elif w in ("-s", "--session"):
                    skip = True
                elif not w.startswith("-") or w == "--list":
                    method = w
                    break
            if method:
                methods[method] = methods.get(method, 0) + 1
    return {"eval_calls": counts.get("eval", 0), "cdp_calls": counts.get("cdp", 0),
            "goto_calls": counts.get("goto", 0), "refused_calls": len(refused),
            "cdp_methods": methods, "refused_commands": refused[:10], "code_ops": counts,
            "bypass_commands": [c[:200] for c in shells if nv_bin_dir and nv_bin_dir in c]}


# --- agents -----------------------------------------------------------------

def gemini_argv(gemini: str) -> list[str]:
    """How to start Gemini CLI. `--gemini` may name its JS entry point: on
    Windows the npm `.cmd` shim runs through cmd.exe, which cuts a
    multi-line `-p` prompt at the first newline."""
    if gemini.endswith((".js", ".mjs")):
        return [exe("node"), gemini]
    return [exe(gemini)]


def kill_tree(proc: subprocess.Popen):
    if WINDOWS:
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(proc.pid)], capture_output=True)
    else:
        os.killpg(proc.pid, signal.SIGKILL)


def run_gemini(prompt: str, work: Path, env: dict, args) -> dict:
    cmd = [*gemini_argv(args.gemini), "-p", prompt, "-m", args.model, "--approval-mode=yolo",
           "--skip-trust", "-o", "stream-json"]
    started = time.time()
    group = {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP} if WINDOWS else {"start_new_session": True}
    proc = subprocess.Popen(cmd, cwd=work, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            text=True, encoding="utf-8", errors="replace", **group)
    try:
        out, err = proc.communicate(timeout=args.run_timeout)
        timed_out = False
    except subprocess.TimeoutExpired:
        kill_tree(proc)
        out, err = proc.communicate()
        timed_out = True
    wall = time.time() - started
    events = []
    for line in out.splitlines():
        line = line.strip()
        if line.startswith("{"):
            try:
                events.append(json.loads(line))
            except json.JSONDecodeError:
                pass
    text = "".join(e.get("content", "") for e in events
                   if e.get("type") == "message" and e.get("role") == "assistant")
    shells = [e.get("parameters", {}).get("command", "") for e in events
              if e.get("type") == "tool_use" and e.get("tool_name") == "run_shell_command"]
    tool_names = [e.get("tool_name") for e in events if e.get("type") == "tool_use"]
    # What each shell command printed (tail), so a failed install or a
    # confusing error explains itself in the summary.
    by_id = {e.get("tool_id"): e.get("parameters", {}).get("command", "") for e in events
             if e.get("type") == "tool_use" and e.get("tool_name") == "run_shell_command"}
    shell_steps = []
    answered = set()
    for e in events:
        if e.get("type") == "tool_result" and e.get("tool_id") in by_id:
            answered.add(e["tool_id"])
            out_text = e.get("output") or (e.get("error") or {}).get("message") or ""
            shell_steps.append({"cmd": by_id[e["tool_id"]][:200], "status": e.get("status"),
                                "tail": out_text[-300:]})
    # Commands that never returned: what a timed-out run was stuck in.
    in_flight = [cmd[:300] for tid, cmd in by_id.items() if tid not in answered]
    result = next((e for e in reversed(events) if e.get("type") == "result"), {})
    stats = result.get("stats") or {}
    models = stats.get("models") or {}
    # stream-json stats carry tokens but no request count: count model turns
    # instead (one turn = one model call; a new one starts after each batch
    # of tool results).
    requests, after_tools = (1 if events else 0), False
    for e in events:
        kind = e.get("type")
        if kind == "tool_result":
            after_tools = True
        elif after_tools and (kind == "tool_use" or (kind == "message" and e.get("role") == "assistant")):
            requests += 1
            after_tools = False
    errors = [e.get("message", "") for e in events if e.get("type") == "error"]
    return {
        "exit": proc.returncode, "timed_out": timed_out, "wall_s": round(wall, 1),
        "text": text, "shell_commands": shells, "shell_steps": shell_steps, "tools_used": tool_names,
        "in_flight": in_flight,
        "requests": requests or None, "models": list(models) if isinstance(models, dict) else [],
        "tokens_in": stats.get("input_tokens"), "tokens_out": stats.get("output_tokens"),
        "tokens_total": stats.get("total_tokens"), "tokens_cached": stats.get("cached"),
        "tool_calls": stats.get("tool_calls"),
        "errors": errors[-3:], "stderr_tail": stderr_tail(err) if proc.returncode else "",
    }


# --- OpenAI-compatible agents ------------------------------------------------
# The same job Gemini CLI does, without the CLI: the model is offered one
# shell tool in the run's workspace and its calls are executed with the
# run's env, for at most as many turns and as long overall as a Gemini run.

SHELL_TOOL = {
    "type": "function",
    "function": {
        "name": "run_shell_command",
        "description": "Run a shell command in the workspace and return its combined stdout and stderr.",
        "parameters": {
            "type": "object",
            "properties": {"command": {"type": "string", "description": "The command to run, as one shell line."}},
            "required": ["command"],
        },
    },
}

OPENAI_DEFAULT_BASE = "https://api.siliconflow.com/v1"
SHELL_TIMEOUT = 240  # Gemini CLI's shell inactivity timeout, for parity
TOOL_OUTPUT_LIMIT = 32000


SECRET_NAME = re.compile(r"API_KEY|TOKEN|SECRET|PASSWORD|CREDENTIAL", re.I)


def openai_endpoint(env: dict, args) -> tuple[str, str]:
    base = (args.base_url or env.get("OPENAI_BASE_URL") or os.environ.get("OPENAI_BASE_URL")
            or OPENAI_DEFAULT_BASE).rstrip("/")
    key = env.get("OPENAI_API_KEY") or env.get("SILICONFLOW_API_KEY") \
        or os.environ.get("OPENAI_API_KEY") or os.environ.get("SILICONFLOW_API_KEY") or ""
    return base, key


def chat_completion(messages: list, env: dict, args, deadline: float) -> tuple[dict | None, str]:
    """One POST /chat/completions, retried on 429/5xx. Returns (reply, error)."""
    base, key = openai_endpoint(env, args)
    if not key:
        return None, "no API key: set OPENAI_API_KEY or SILICONFLOW_API_KEY"
    body = json.dumps({"model": args.model, "messages": messages, "tools": [SHELL_TOOL]}).encode()
    wait, last = 5.0, ""
    for _ in range(3):
        req = urllib.request.Request(base + "/chat/completions", data=body, method="POST",
                                     headers={"Content-Type": "application/json",
                                              "Authorization": f"Bearer {key}"})
        try:
            with urllib.request.urlopen(req, timeout=max(10, min(600, deadline - time.time()))) as r:
                return json.load(r), ""
        except urllib.error.HTTPError as e:
            last = f"status: {e.code}: {e.read()[:200].decode('utf-8', 'replace')}"
            if e.code not in (429, 500, 502, 503):
                break
        except OSError as e:
            last = f"fetch failed: {e}"
        if time.time() + wait > deadline:
            break
        time.sleep(wait)
        wait *= 2
    return None, last


def run_openai(prompt: str, work: Path, env: dict, args) -> dict:
    """The run_gemini record shape, from a plain chat-completions loop."""
    started = time.time()
    deadline = started + args.run_timeout
    messages = [{"role": "user", "content": prompt}]
    shells, shell_steps, texts, errors = [], [], [], []
    # Everything the model was shown or wrote, for the secrets check
    # (`secret_in_context`); dropped before the record is written.
    context = []
    tokens_in = tokens_out = tokens_total = tokens_cached = 0
    requests = tool_calls = 0
    timed_out = False
    exit_code = 0
    # The model's commands run without this job's credentials: the harness
    # makes the model calls itself, and a page may ask an agent for anything.
    shell_env = {k: v for k, v in env.items() if not SECRET_NAME.search(k)}
    group = {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP} if WINDOWS else {"start_new_session": True}
    for _turn in range(GEMINI_SETTINGS["model"]["maxSessionTurns"]):
        if time.time() > deadline:
            timed_out = True
            break
        reply, err = chat_completion(messages, env, args, deadline)
        if reply is None:
            errors.append(err)
            exit_code = 1
            break
        requests += 1
        usage = reply.get("usage") or {}
        tokens_in += usage.get("prompt_tokens") or 0
        tokens_out += usage.get("completion_tokens") or 0
        tokens_total += usage.get("total_tokens") or 0
        tokens_cached += (usage.get("prompt_tokens_details") or {}).get("cached_tokens") or 0
        choice = (reply.get("choices") or [{}])[0]
        msg = choice.get("message") or {}
        if msg.get("content"):
            texts.append(msg["content"])
        calls = msg.get("tool_calls") or []
        messages.append({"role": "assistant", "content": msg.get("content") or "",
                         **({"tool_calls": calls} if calls else {})})
        if not calls:
            break
        for call in calls:
            tool_calls += 1
            try:
                command = json.loads((call.get("function") or {}).get("arguments") or "{}").get("command", "")
            except json.JSONDecodeError:
                command = ""
            shells.append(command)
            try:
                p = subprocess.run(["bash", "-lc", command], cwd=work, env=shell_env, capture_output=True,
                                   text=True, encoding="utf-8", errors="replace",
                                   timeout=min(SHELL_TIMEOUT, max(10, deadline - time.time())), **group)
                output, status = (p.stdout or "") + (p.stderr or ""), "success" if p.returncode == 0 else "error"
            except subprocess.TimeoutExpired as e:
                output, status = ((e.stdout or b"").decode("utf-8", "replace") if isinstance(e.stdout, bytes)
                                  else (e.stdout or "")) + "\n[command timed out]", "error"
            shell_steps.append({"cmd": command[:200], "status": status, "tail": output[-300:]})
            context.append(command)
            context.append(output)
            if len(output) > TOOL_OUTPUT_LIMIT:
                output = output[:2000] + "\n[output truncated]\n" + output[-TOOL_OUTPUT_LIMIT + 2000:]
            messages.append({"role": "tool", "tool_call_id": call.get("id") or "",
                             "content": output or "(no output)"})
    else:
        errors.append("turn limit reached")
    return {
        "exit": exit_code, "timed_out": timed_out, "wall_s": round(time.time() - started, 1),
        "text": "".join(texts), "shell_commands": shells, "shell_steps": shell_steps,
        "tools_used": ["run_shell_command"] * tool_calls,
        "in_flight": [],
        "requests": requests or None, "models": [args.model] if requests else [],
        "tokens_in": tokens_in or None, "tokens_out": tokens_out or None,
        "tokens_total": tokens_total or None, "tokens_cached": tokens_cached or None,
        "tool_calls": tool_calls,
        "errors": errors[-3:], "stderr_tail": errors[-1] if errors and exit_code else "",
        "_context": "\n".join(context + texts),
    }


# --- Claude Code --------------------------------------------------------------
# Claude Code headless (`claude -p`), a fresh config per run: no user
# settings, plugins, skills or MCP servers but the tool's own. Its shell is
# its Bash tool; web tools and subagents are off, as web_fetch is for Gemini.

CLAUDE_TOOLS = "Bash Read Skill Glob Grep"
CLAUDE_DENIED = "WebFetch WebSearch Task Agent"
# What a nested Claude Code must not inherit: a parent session's ids,
# sockets and sync settings (the run would report into it), and keys.
CLAUDE_PARENT = re.compile(r"^(CLAUDE|CLAUDECODE$|ANTHROPIC_API_KEY$)")


def claude_env(env: dict) -> dict:
    """Claude Code's environment, which its Bash tool (the agent's shell)
    inherits: no keys. A key the job has ($ANTHROPIC_API_KEY, CI) reaches
    Claude Code through `apiKeyHelper` from a private file instead."""
    kept = {k: v for k, v in env.items() if not CLAUDE_PARENT.match(k) and not SECRET_NAME.search(k)}
    config = Path(env["CLAUDE_CONFIG_DIR"])
    kept["CLAUDE_CONFIG_DIR"] = str(config)
    key = os.environ.get("ANTHROPIC_API_KEY")
    if key:
        config.mkdir(parents=True, exist_ok=True)
        secret = config.parent / "claude-key"
        secret.write_text(key)
        secret.chmod(0o600)
        settings = {"apiKeyHelper": f"cat {shlex.quote(str(secret))}"}
        # Another Anthropic-compatible endpoint (OpenRouter): the key above
        # is that endpoint's.
        base = os.environ.get("ANTHROPIC_BASE_URL")
        if base:
            settings["env"] = {"ANTHROPIC_BASE_URL": base}
        (config / "settings.json").write_text(json.dumps(settings))
    return kept


def run_claude(prompt: str, work: Path, env: dict, args, tool: str) -> dict:
    """The run_gemini record shape, from Claude Code's stream-json."""
    cmd = [exe(args.claude), "-p", prompt, "--model", args.model, "--output-format", "stream-json", "--verbose",
           "--max-turns", str(GEMINI_SETTINGS["model"]["maxSessionTurns"]), "--strict-mcp-config",
           "--allowedTools", CLAUDE_TOOLS, "--disallowedTools", CLAUDE_DENIED]
    if TOOLS[tool]["cmd"] == "navigera" and args.mode == "skilled":
        cmd += ["--plugin-dir", str(REPO / "skills")]
    started = time.time()
    proc = subprocess.Popen(cmd, cwd=work, env=claude_env(env), stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            text=True, encoding="utf-8", errors="replace", start_new_session=True)
    try:
        out, err = proc.communicate(timeout=args.run_timeout)
        timed_out = False
    except subprocess.TimeoutExpired:
        kill_tree(proc)
        out, err = proc.communicate()
        timed_out = True
    events = []
    for line in out.splitlines():
        if line.startswith("{"):
            try:
                events.append(json.loads(line))
            except json.JSONDecodeError:
                pass
    texts, shells, uses, results, message_ids, skills = [], [], {}, {}, set(), []
    for e in events:
        msg = e.get("message") or {}
        for block in msg.get("content") or [] if isinstance(msg.get("content"), list) else []:
            kind = block.get("type")
            if e.get("type") == "assistant" and kind == "text":
                texts.append(block.get("text", ""))
            elif e.get("type") == "assistant" and kind == "tool_use":
                uses[block.get("id")] = block
                if block.get("name") == "Bash":
                    shells.append((block.get("input") or {}).get("command", ""))
                elif block.get("name") == "Skill":
                    skills.append(str((block.get("input") or {}).get("skill", "")))
            elif e.get("type") == "user" and kind == "tool_result":
                content = block.get("content")
                if isinstance(content, list):
                    content = "".join(c.get("text", "") for c in content if isinstance(c, dict))
                results[block.get("tool_use_id")] = (str(content or ""), bool(block.get("is_error")))
        if e.get("type") == "assistant" and msg.get("id"):
            message_ids.add(msg["id"])
    shell_steps, in_flight, context = [], [], []
    for tid, use in uses.items():
        command = (use.get("input") or {}).get("command", "") if use.get("name") == "Bash" else ""
        if tid in results:
            text, error = results[tid]
            context.append(text)
            if use.get("name") == "Bash":
                shell_steps.append({"cmd": command[:200], "status": "error" if error else "success",
                                    "tail": text[-300:]})
        elif command:
            in_flight.append(command[:300])
    result = next((e for e in reversed(events) if e.get("type") == "result"), {})
    usage = result.get("usage") or {}
    fresh, written = usage.get("input_tokens"), usage.get("cache_creation_input_tokens") or 0
    read = usage.get("cache_read_input_tokens") or 0
    tokens_in = (fresh + written + read) if isinstance(fresh, int) else None
    errors = [result.get("result", "")] if result.get("is_error") else []
    if result.get("subtype") not in (None, "success"):
        errors.append(str(result.get("subtype")))
    return {
        "exit": proc.returncode, "timed_out": timed_out, "wall_s": round(time.time() - started, 1),
        "text": "".join(texts) or result.get("result", ""), "shell_commands": shells, "shell_steps": shell_steps,
        "tools_used": [u.get("name") for u in uses.values()], "in_flight": in_flight,
        "requests": len(message_ids) or result.get("num_turns"), "models": [args.model] if events else [],
        "tokens_in": tokens_in, "tokens_out": usage.get("output_tokens"),
        "tokens_total": (tokens_in or 0) + (usage.get("output_tokens") or 0) or None,
        "tokens_cached": read or None, "tool_calls": len(uses),
        "cost_usd": result.get("total_cost_usd"), "skills_loaded": skills,
        "errors": errors[-3:], "stderr_tail": stderr_tail(err) if proc.returncode else "",
        "_context": "\n".join(context + texts),
    }


def stderr_tail(err: str, limit: int = 1500) -> str:
    """The end of Gemini CLI's stderr without JS stack frames: a 1500-char
    tail of a raw stack trace is all `at …` lines and no error message."""
    lines = [l for l in err.splitlines() if not re.match(r"\s+at ", l)]
    return "\n".join(lines)[-limit:]


def scripted_plan(tool: str, task: str, base: str) -> list[list[str]]:
    """Known-good navigera plans (refs found by --text / selectors)."""
    s = ["-s", "eval"]
    if TOOLS[tool].get("engine"):
        s += ["--engine", TOOLS[tool]["engine"]]
    plans = {
        "lookup": [["start"], ["goto", f"{base}/shop/p/103"], ["wait", "--selector", "#stock"],
                   ["--raw", "ax", "--selector", "#detail"]],
        "purchase": [["start"], ["goto", f"{base}/shop?q=brass+sprocket"], ["click", "--text", "Accept all"],
                     ["click", "--text", "Add Brass Sprocket to cart"],
                     ["wait", "--js", "document.querySelector('#cart-count').textContent === '1'"],
                     ["click", "--text", "Add Brass Sprocket to cart"],
                     ["wait", "--js", "document.querySelector('#cart-count').textContent === '2'"],
                     ["goto", f"{base}/shop?q=titanium+widget"], ["click", "--text", "Add Titanium Widget to cart"],
                     ["wait", "--js", "document.querySelector('#cart-count').textContent === '3'"],
                     ["goto", f"{base}/cart"], ["fill", "--text", "Coupon code", "SAVE10"],
                     ["click", "--text", "Apply coupon"], ["wait", "--text", "Discount (SAVE10)"],
                     ["click", "--text", "Proceed to checkout"], ["fill", "--selector", "#name", "Ada Lovelace"],
                     ["select", "--selector", "#country", "Canada"],
                     ["click", "--selector", "input[value=express]"], ["click", "--text", "Continue to payment"],
                     ["eval", "() => { const d = document.querySelector('#payframe').contentDocument;"
                              " for (const [id, v] of [['card','4242 4242 4242 4242'],['exp','12/30'],['cvc','123']])"
                              " { const el = d.getElementById(id); el.value = v; el.dispatchEvent(new Event('input')); } return true; }"],
                     ["click", "--text", "Place order"], ["wait", "--url", "/orders/"],
                     ["--raw", "eval", "document.querySelector('#order-id').textContent"]],
        "account": [["start"], ["goto", f"{base}/account"], ["fill", "--selector", "#email", "demo@acme.test"],
                    ["fill", "--selector", "#password", "hunter2"], ["press", "Enter", "--selector", "#password"],
                    ["click", "--text", "Next page"], ["--raw", "ax", "--selector", "table"]],
        "docs": [["start"], ["goto", f"{base}/shop"], ["click", "--text", "Docs"],
                 ["click", "--text", "Returns FAQ"], ["--raw", "ax", "--selector", "#returns-faq"]],
        "support": [["start"], ["goto", f"{base}/support"],
                    ["eval", "() => { const d = document.querySelector('iframe').contentDocument;"
                             " d.getElementById('category').value = 'Billing';"
                             " d.querySelector('input[value=high]').checked = true;"
                             " d.getElementById('message').value = 'Charged twice for order A-1042';"
                             " d.getElementById('send').click(); return true; }"],
                    ["wait", "--ms", "500"],
                    ["--raw", "eval", "document.querySelector('iframe').contentDocument.body.innerText"]],
        "preferences": [["start"], ["goto", f"{base}/preferences"], ["click", "--text", "Accept all"],
                        ["click", "--selector", "input[name=price_drop]"],
                        ["click", "--selector", "input[name=newsletter]"],
                        ["select", "--selector", "select[name=currency]", "EUR"],
                        ["select", "--selector", "select[name=history_page_size]", "50"],
                        ["click", "--text", "Save preferences"], ["wait", "--text", "Preferences saved."],
                        ["--raw", "text", "--selector", "#saved"]],
    }
    if task == "api":
        with urllib.request.urlopen(base + "/__state", timeout=10) as r:
            api = json.load(r)["api_base"]
        plans["api"] = [["start"], ["goto", f"{base}/login?next=/account/api"],
                        ["fill", "--selector", "#email", "demo@acme.test"],
                        ["fill", "--selector", "#password", "hunter2"], ["press", "Enter", "--selector", "#password"],
                        ["wait", "--text", "Partner API"], ["goto", api + "/"],
                        ["--raw", "eval", "fetch('/v1/webhooks', {method: 'POST', headers: {'Content-Type': "
                                          "'application/json'}, body: JSON.stringify({url: "
                                          "'https://hooks.example.test/acme', events: ['order.shipped']})})"
                                          ".then(r => r.text())"]]
    plan = [s + p for p in plans[task]]
    if TOOLS[tool].get("engine"):
        # Which engine the session runs on, from navigera itself: a plan that
        # passed on Chrome would otherwise read the same.
        plan.insert(1, s + ["status"])
    return plan + [s + ["quit"]]


def run_scripted(tool: str, task: str, base: str, work: Path, env: dict) -> dict:
    env = {**env, "NAVIGERA_OUTPUT": "json"}  # the plans' results are read as JSON
    started = time.time()
    shells, outputs = [], []
    plan = scripted_plan(tool, task, base)
    for argv in plan:
        p = subprocess.run([exe("navigera", env), *argv], cwd=work, env=env, capture_output=True, text=True,
                           encoding="utf-8", errors="replace", timeout=120)
        shells.append("navigera " + " ".join(argv))
        outputs.append(p.stdout)
        if argv[-1] == "status" and p.returncode == 0:
            engine = status_engine(p.stdout)
            if engine != TOOLS[tool]["engine"]:
                subprocess.run([exe("navigera", env), *plan[-1]], cwd=work, env=env, capture_output=True, timeout=60)
                return {"exit": 1, "timed_out": False, "wall_s": round(time.time() - started, 1), "text": "",
                        "shell_commands": shells, "tools_used": [], "requests": 0, "engine": engine,
                        "errors": [f"status says engine {engine!r}, want {TOOLS[tool]['engine']!r}"]}
            continue
        if p.returncode != 0:
            # The session must not outlive a failed plan: the next run would
            # find it and drive the wrong browser.
            subprocess.run([exe("navigera", env), *plan[-1]], cwd=work, env=env, capture_output=True, timeout=60)
            return {"exit": p.returncode, "timed_out": False, "wall_s": round(time.time() - started, 1),
                    "text": "", "shell_commands": shells, "tools_used": [], "requests": 0,
                    "errors": [p.stdout[-500:] + p.stderr[-500:]], "stderr_tail": p.stderr[-800:]}
    last = outputs[-2] if len(outputs) > 1 else ""
    res = {"exit": 0, "timed_out": False, "wall_s": round(time.time() - started, 1),
           "text": "FINAL ANSWER: " + " ".join(last.split())[-600:], "shell_commands": shells,
           "tools_used": ["run_shell_command"] * len(shells), "requests": 0, "errors": []}
    if TOOLS[tool].get("engine"):
        res["engine"] = TOOLS[tool]["engine"]
    return res


def status_engine(out: str):
    """The `engine` of a `status` answer (JSON lines), or None."""
    for line in out.splitlines():
        try:
            doc = json.loads(line)
        except ValueError:
            continue
        if isinstance(doc, dict):
            found = doc.get("engine", (doc.get("result") or {}).get("engine")
                            if isinstance(doc.get("result"), dict) else None)
            if found:
                return found
    return None


TOOL_PATTERNS = ("agent-browser", "playwright-cli", "cli-daemon", "navigera")

# Windows has no pkill -f: match command lines through CIM, skip this
# harness and its ancestors (their command lines name the tools too).
WIN_CLEANUP = r"""
$keep = @{}; $p = $PID
while ($p) { $keep[[int]$p] = 1; $p = (Get-CimInstance Win32_Process -Filter "ProcessId=$p").ParentProcessId }
foreach ($x in $env:KEEP_PIDS -split ',') { if ($x) { $keep[[int]$x] = 1 } }
Get-CimInstance Win32_Process | Where-Object {
  -not $keep[[int]$_.ProcessId] -and $_.CommandLine -and (
    $_.CommandLine -like "*$env:RUN_ROOT*" -or
    $_.Name -in @('navigera.exe', 'agent-browser.exe') -or
    ($_.Name -eq 'node.exe' -and ($_.CommandLine -match 'playwright-cli|cli-daemon|agent-browser')))
} | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
"""


def cleanup(root: Path):
    """Each tool's own daemon/browser must not leak into the next run."""
    if WINDOWS:
        env = {**os.environ, "RUN_ROOT": root.name, "KEEP_PIDS": str(os.getpid())}
        subprocess.run(["powershell", "-NoProfile", "-NonInteractive", "-Command", WIN_CLEANUP],
                       env=env, capture_output=True, timeout=120)
        return
    for pat in TOOL_PATTERNS:
        subprocess.run(["pkill", "-f", f"{pat}.*{root.name}"], capture_output=True)
    # A tool's daemon and its browser rarely name the run's directory on
    # their command line, but their environment does ($HOME,
    # $XDG_RUNTIME_DIR): on Linux, find them by that.
    for pid in run_processes(root):
        try:
            os.kill(pid, signal.SIGKILL)
        except OSError:
            pass


def run_processes(root: Path) -> list[int]:
    """Linux: the processes whose environment points into the run's root."""
    proc = Path("/proc")
    if not proc.is_dir():
        return []
    here = str(root).encode()
    pids = []
    for p in proc.iterdir():
        if not p.name.isdigit() or int(p.name) == os.getpid():
            continue
        try:
            environ = (p / "environ").read_bytes()
        except OSError:
            continue
        values = (e.partition(b"=")[2] for e in environ.split(b"\0"))
        if any(v == here or v.startswith(here + b"/") for v in values):
            pids.append(int(p.name))
    return pids


# --- checks -----------------------------------------------------------------

def final_answer(text: str) -> str:
    m = re.findall(r"FINAL ANSWER:\s*(.+)", text)
    return m[-1].strip() if m else text.strip()[-400:]


def expected_browser(tool: str) -> str | None:
    """The browser a tool must stay on, as the site sees it (User-Agent)."""
    spec = TOOLS.get(tool, {})
    if spec.get("engine") == "lightpanda" or spec.get("env", {}).get("AGENT_BROWSER_ENGINE") == "lightpanda":
        return "Lightpanda"
    return None


# --- live-truth graders -----------------------------------------------------
# Ported from browser-cli's bench/grade.ts (the head-to-head's phase-1
# tasks): the truth is read from the live source at grading time, and the
# answer passes on the same tolerances theirs uses.

_truth_cache: dict[str, str] = {}


def _fetch_text(url: str, headers: dict | None = None) -> str:
    if url not in _truth_cache:
        hdrs = {"User-Agent": "navigera agent-eval grader", **(headers or {})}
        token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN")
        if token and url.startswith("https://api.github.com/"):
            hdrs["Authorization"] = f"Bearer {token}"  # the unauthenticated rate limit is per-IP
        req = urllib.request.Request(url, headers=hdrs)
        with urllib.request.urlopen(req, timeout=30) as r:
            _truth_cache[url] = r.read().decode("utf-8", "replace")
    return _truth_cache[url]


def _numbers_in(text: str) -> list[float]:
    out = []
    for m in re.finditer(r"(\d[\d,]*(?:\.\d+)?)\s*(million|billion|[kmb])?\b", text, re.I):
        n = float(m.group(1).replace(",", ""))
        unit = (m.group(2) or "").lower()
        if unit == "k":
            n *= 1e3
        elif unit in ("m", "million"):
            n *= 1e6
        elif unit in ("b", "billion"):
            n *= 1e9
        out.append(n)
    return out


def _near(values: list[float], target: float, tolerance: float) -> bool:
    return any(abs(v - target) <= abs(target) * tolerance for v in values)


def _grade_github_latest_release(spec: dict, answer: str) -> list[str]:
    release = json.loads(_fetch_text(
        f"https://api.github.com/repos/{spec['repo']}/releases/latest",
        {"Accept": "application/vnd.github+json"}))
    tag = release["tag_name"]
    zip_asset = next((a for a in release["assets"] if a["name"] == spec["asset"]), None)
    nums = _numbers_in(answer)
    tag_ok = tag in answer or tag.split("-v", 1)[-1] in answer
    count_ok = any(float(c) in nums for c in (len(release["assets"]), len(release["assets"]) + 2))
    size_ok = bool(zip_asset) and (
        _near(nums, zip_asset["size"] / 1e6, 0.02)
        or _near(nums, zip_asset["size"] / 2**20, 0.02)
        or float(zip_asset["size"]) in nums)
    why = []
    if not tag_ok:
        why.append(f"release tag {tag!r} not in answer")
    if not count_ok:
        why.append(f"asset count {len(release['assets'])} (or +2) not in answer")
    if not size_ok:
        why.append(f"{spec['asset']} size {zip_asset['size'] / 1e6:.1f} MB not in answer" if zip_asset
                   else f"{spec['asset']} not in the latest release")
    return why


def _grade_wikipedia_population(spec: dict, answer: str) -> list[str]:
    api = (f"https://en.wikipedia.org/w/api.php?action=parse&page={spec['page']}"
           "&prop=wikitext&section=0&format=json")
    wikitext = str((json.loads(_fetch_text(api)).get("parse") or {}).get("wikitext", {}).get("*", ""))
    figures = [float(m.replace(",", "")) for m in re.findall(
        r"population_(?:total|urban|metro|density_km2)?\w*\s*=\s*\{?\{?(?:[^|}\n]*\|)?\s*([\d,]{6,})", wikitext)]
    said = re.sub(r"\s+", " ", answer.lower())
    why = []
    for needle in spec.get("contains", []):
        if needle.lower() not in said:
            why.append(f"{needle!r} not in answer")
    if not any(_near(_numbers_in(answer), f, 0.01) for f in figures):
        why.append(f"population not in answer (infobox figures {', '.join(f'{f:.0f}' for f in figures)})")
    return why


def _grade_webscraper_laptops_max(answer: str) -> list[str]:
    base = "https://webscraper.io/test-sites/e-commerce/static/computers/laptops"
    best = None
    for page in range(1, 60):
        try:
            body = _fetch_text(f"{base}?page={page}")
        except urllib.error.HTTPError as e:
            if e.code == 404:
                break
            raise
        cards = body.split('class="card thumbnail"')[1:]
        if not cards:
            break
        for card in cards:
            price_m = re.search(r"\$([\d,.]+)", card)
            title_m = re.search(r'title="([^"]+)"', card)
            if not price_m:
                raise RuntimeError(f"no price on {title_m.group(1) if title_m else '?'!r}")
            price = float(price_m.group(1).replace(",", ""))
            if best is None or price > best[1]:
                best = (title_m.group(1) if title_m else "", price)
    if best is None:
        raise RuntimeError("grader could not read the laptop pages")
    if not _near(_numbers_in(answer), best[1], 0.001):
        return [f"most expensive laptop ${best[1]:.2f} ({best[0]}) not in answer"]
    return []


# --- post-run state probe + state graders -----------------------------------
# Five of browser-cli's bench tasks grade from the browser state the run
# leaves behind (its open tabs), not from the final answer (their
# bench/grade.ts reads the tabs over CDP). The probe reads that state
# through the tool under test, after the model loop ends and before
# cleanup: list the tabs, read each tab's text. A probe that ran and found
# no matching tab is evidence (a genuine fail); a probe that itself failed
# is a grader error (the tool was not judged), never a pass.

STATE_CHECK_KEYS = ("tab_url_contains", "tab_text_contains", "tab_text_regex",
                    "httpbin_pizza", "instagram_followers")


def needs_state_probe(task: dict) -> bool:
    return any(k in task.get("check", {}) for k in STATE_CHECK_KEYS)


def _probe_run(cmd: list[str], env: dict, timeout: int = 60) -> tuple[int, str]:
    try:
        p = subprocess.run(cmd, env=env, capture_output=True, text=True,
                           encoding="utf-8", errors="replace", timeout=timeout)
        return p.returncode, (p.stdout or "") + (p.stderr or "")
    except Exception as e:
        return -1, f"{type(e).__name__}: {e}"


def _json_objects(text: str) -> list:
    """Every JSON value in a tool's output: the whole text, else per line."""
    text = text.strip()
    if not text:
        return []
    try:
        return [json.loads(text)]
    except json.JSONDecodeError:
        pass
    out = []
    for line in text.splitlines():
        line = line.strip()
        if line.startswith(("{", "[")):
            try:
                out.append(json.loads(line))
            except json.JSONDecodeError:
                pass
    return out


def _unwrap(obj):
    """navigera --output json wraps results: {"ok": true, "result": ...}."""
    if isinstance(obj, dict) and "result" in obj and obj.get("ok") is not False:
        return obj["result"]
    return obj


def _tabs_from(obj) -> list[dict]:
    obj = _unwrap(obj)
    if isinstance(obj, list):
        raw = obj
    elif isinstance(obj, dict):
        raw = list(obj.get("tabs") or []) + list(obj.get("user_tabs") or [])
    else:
        raw = []
    tabs = []
    for t in raw:
        if not isinstance(t, dict):
            continue
        tabs.append({
            # navigera tab-list names the target id "target"; browser-cli
            # tabs --json uses "id" (short for task tabs, target id else).
            "id": t.get("id") or t.get("target") or t.get("targetId") or t.get("target_id"),
            "index": t.get("index"),
            "url": t.get("url") or "",
            "title": t.get("title") or "",
            "owner": t.get("owner") or t.get("task") or t.get("taskName"),
            "current": bool(t.get("current") or t.get("active")),
        })
    return tabs


def _navigera_text(out: str) -> str:
    parts = []
    for obj in _json_objects(out):
        obj = _unwrap(obj)
        if isinstance(obj, dict):
            for key in ("text", "content", "body"):
                if isinstance(obj.get(key), str):
                    parts.append(obj[key])
            if isinstance(obj.get("lines"), list):
                parts += [str(x) for x in obj["lines"]]
        elif isinstance(obj, str):
            parts.append(obj)
    return "\n".join(parts) if parts else out


def _probe_navigera(env: dict) -> dict:
    penv = {**env, "NAVIGERA_OUTPUT": "json"}
    nav = exe("navigera", penv)
    probe = {"tool": "navigera", "sessions": [], "tabs": [], "errors": []}
    rc, out = _probe_run([nav, "sessions"], penv)
    names = []
    for obj in _json_objects(out):
        obj = _unwrap(obj)
        if isinstance(obj, dict):
            for s in obj.get("sessions") or []:
                if isinstance(s, dict) and s.get("name"):
                    names.append(str(s["name"]))
                elif isinstance(s, str):
                    names.append(s)
    if rc != 0 and not names:
        probe["errors"].append(f"navigera sessions failed ({rc}): {out[-300:]}")
    for name in dict.fromkeys(names):
        rc, out = _probe_run([nav, "-s", name, "tab-list"], penv)
        tabs = []
        for obj in _json_objects(out):
            tabs += _tabs_from(obj)
        if rc != 0 or not tabs:
            probe["errors"].append(f"navigera -s {name} tab-list ({rc}): {out[-300:]}")
            continue
        probe["sessions"].append(name)
        was_current = next((t for t in tabs if t.get("current")), None)
        for tab in tabs:
            tab["session"] = name
            sel = tab["id"] if tab["id"] is not None else tab["index"]
            if sel is not None:
                _probe_run([nav, "-s", name, "tab-select", str(sel)], penv)
            rc, out = _probe_run([nav, "-s", name, "text"], penv)
            tab["text"] = _navigera_text(out) if rc == 0 else ""
            if rc == 0 and not tab["text"].strip():
                # A JSON document (httpbin's /post) renders with no innerText
                # for `text` to read; its textContent carries the JSON.
                rc2, out2 = _probe_run(
                    [nav, "-s", name, "eval",
                     "document.body ? document.body.textContent : ''"], penv)
                if rc2 == 0:
                    tab["text"] = _navigera_text(out2)
            if rc == 0 and not tab["text"].strip():
                # A tab still committing its navigation can read empty;
                # one settled re-read before calling it evidence.
                time.sleep(2)
                rc2, out2 = _probe_run([nav, "-s", name, "text"], penv)
                if rc2 == 0 and _navigera_text(out2).strip():
                    tab["text"] = _navigera_text(out2)
            if rc != 0:
                tab["text_error"] = f"navigera -s {name} text ({rc}): {out[-200:]}"
                probe["errors"].append(tab["text_error"])
            probe["tabs"].append(tab)
        if was_current is not None:
            # Probing tab-selects every tab; put the session back on the
            # tab it was on so the probe leaves no side effect behind.
            sel = was_current["id"] if was_current["id"] is not None \
                else was_current["index"]
            if sel is not None:
                _probe_run([nav, "-s", name, "tab-select", str(sel)], penv)
    return probe


def _cdp_evaluate(ws_url: str, expression: str, timeout: float = 10.0):
    """One Runtime.evaluate over a target websocket (minimal client:
    handshake, one masked text frame, read until the id=1 reply)."""
    import base64 as _b64
    import hashlib as _hl
    import os as _os
    import socket as _sock
    from urllib.parse import urlparse as _up
    u = _up(ws_url)
    sock = _sock.create_connection((u.hostname, u.port or 80), timeout=timeout)
    try:
        key = _b64.b64encode(_os.urandom(16)).decode()
        sock.sendall((f"GET {u.path} HTTP/1.1\r\nHost: {u.hostname}:{u.port}\r\n"
                      "Upgrade: websocket\r\nConnection: Upgrade\r\n"
                      f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n").encode())
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = sock.recv(4096)
            if not chunk:
                raise ConnectionError("websocket handshake closed")
            buf += chunk
        if b" 101" not in buf.split(b"\r\n", 1)[0]:
            raise ConnectionError(f"websocket handshake: {buf[:80]!r}")
        _hl.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode())  # accept not verified
        payload = json.dumps({"id": 1, "method": "Runtime.evaluate",
                              "params": {"expression": expression,
                                         "returnByValue": True}}).encode()
        mask = _os.urandom(4)
        header = bytearray([0x81])
        n = len(payload)
        if n < 126:
            header.append(0x80 | n)
        elif n < 65536:
            header.append(0x80 | 126)
            header += n.to_bytes(2, "big")
        else:
            header.append(0x80 | 127)
            header += n.to_bytes(8, "big")
        sock.sendall(bytes(header) + mask +
                     bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))
        data = buf.split(b"\r\n\r\n", 1)[1]
        message = b""
        while True:
            while len(data) < 2:
                chunk = sock.recv(65536)
                if not chunk:
                    raise ConnectionError("websocket closed")
                data += chunk
            fin, opcode = data[0] & 0x80, data[0] & 0x0F
            length = data[1] & 0x7F
            off = 2
            if length == 126:
                while len(data) < off + 2:
                    data += sock.recv(65536)
                length = int.from_bytes(data[off:off + 2], "big")
                off += 2
            elif length == 127:
                while len(data) < off + 8:
                    data += sock.recv(65536)
                length = int.from_bytes(data[off:off + 8], "big")
                off += 8
            while len(data) < off + length:
                chunk = sock.recv(65536)
                if not chunk:
                    raise ConnectionError("websocket closed")
                data += chunk
            frame, data = data[off:off + length], data[off + length:]
            if opcode == 9:  # ping -> pong
                pong = bytearray([0x8A, 0x80 | len(frame)])
                sock.sendall(bytes(pong) + mask +
                             bytes(b ^ mask[i % 4] for i, b in enumerate(frame)))
                continue
            if opcode == 8:
                raise ConnectionError("websocket close frame")
            message += frame
            if fin:
                msg = json.loads(message.decode("utf-8", "replace"))
                if msg.get("id") == 1:
                    return (msg.get("result") or {}).get("result", {}).get("value")
                message = b""
    finally:
        sock.close()


_CDP_PAGE_EXPR = ("JSON.stringify({url: location.href, title: document.title, "
                  "text: document.body ? document.body.textContent.slice(0, 50000) : ''})")


def _cdp_pages(port: int) -> list[dict]:
    """Open pages read over raw CDP, the way browser-cli's own bench
    grader reads them (bench/grade.ts openPages): /json/list plus one
    Runtime.evaluate per page target. Independent of browser-cli's
    task records, which can vanish before the probe runs (2026-12-05
    instagram runs: tabs listed, their tasks already reaped)."""
    with urllib.request.urlopen(f"http://127.0.0.1:{port}/json/list", timeout=10) as r:
        targets = json.loads(r.read())
    pages = []
    for t in targets:
        if t.get("type") != "page" or not t.get("webSocketDebuggerUrl"):
            continue
        page = {"id": t.get("id"), "url": t.get("url") or "",
                "title": t.get("title") or "", "text": ""}
        try:
            value = _cdp_evaluate(t["webSocketDebuggerUrl"], _CDP_PAGE_EXPR)
            if value:
                got = json.loads(value)
                page["url"] = got.get("url") or page["url"]
                page["title"] = got.get("title") or page["title"]
                page["text"] = got.get("text") or ""
        except Exception:
            pass
        pages.append(page)
    return pages


def _probe_browser_cli(env: dict) -> dict:
    browser = exe("browser", env)
    probe = {"tool": "browser-cli", "tabs": [], "errors": []}
    # tasks --json names each task ("name"); a tab's owner in tabs --json
    # is that same name. The name list drives the per-task fallback.
    task_names = []
    rc, out = _probe_run([browser, "tasks", "--json"], env)
    for obj in _json_objects(out):
        entries = obj if isinstance(obj, list) else (obj.get("tasks") or []) \
            if isinstance(obj, dict) else []
        for e in entries:
            if isinstance(e, dict) and e.get("name"):
                task_names.append(str(e["name"]))
    rc, out = _probe_run([browser, "tabs", "--all", "--json"], env)
    tabs = []
    for obj in _json_objects(out):
        tabs += _tabs_from(obj)
    if rc != 0 or not tabs:
        # `tabs --all` refuses when the session holds several tasks
        # ("Multiple browser tasks for this session — pass --task
        # <name>": 2026-12-05 phase-2 instagram runs, where retries
        # left several tasks). List per task instead.
        tabs = []
        for name in task_names:
            rc2, out2 = _probe_run([browser, "tabs", "--task", name, "--json"], env)
            got = []
            if rc2 == 0:
                for obj in _json_objects(out2):
                    got += _tabs_from(obj)
            if got:
                for t in got:
                    if not t.get("owner"):
                        t["owner"] = name
                tabs += got
            else:
                probe["errors"].append(
                    f"browser tabs --task {name} ({rc2}): {out2[-200:]}")
    for tab in tabs:
        if tab.get("owner") and tab["owner"] != "you":
            tab["owner_name"] = str(tab["owner"])
    # Page texts over raw CDP first (task-independent); the CLI read
    # below only fills tabs CDP could not match.
    cdp = []
    port = env.get("EVAL_BROWSER_CLI_PORT")
    if port:
        try:
            cdp = _cdp_pages(int(port))
        except Exception as e:
            probe["errors"].append(f"cdp pages ({type(e).__name__}): {e}")
    if not tabs and cdp:
        tabs = [{"id": p["id"], "index": None, "url": p["url"], "title": p["title"],
                 "owner": None, "current": False, "text": p["text"]} for p in cdp]
        probe["tabs"] = tabs
        return probe
    if not tabs:
        probe["errors"].append(f"browser tabs --all --json ({rc}): {out[-300:]}")
        return probe
    by_url = {}
    for p in cdp:
        by_url.setdefault(p["url"], p)
        by_url.setdefault(urllib.parse.unquote(p["url"]), p)
    for tab in tabs:
        page = by_url.get(tab["url"]) or by_url.get(urllib.parse.unquote(tab["url"]))
        if page is None:
            decoded = urllib.parse.unquote(tab["url"])
            for p in cdp:
                other = urllib.parse.unquote(p["url"])
                if other.startswith(decoded) or decoded.startswith(other):
                    page = p
                    break
        if page is not None and page["text"]:
            tab["text"] = page["text"]
            probe["tabs"].append(tab)
            continue
        cmd = [browser, "text"]
        if tab["id"] is not None:
            cmd += ["-t", str(tab["id"])]
        owner = tab.get("owner")
        if owner and owner != "you":
            cmd += ["--task", str(owner)]
        rc, out = _probe_run(cmd, env, timeout=30)
        if rc == -1:  # a tab still navigating can hang one read; retry once
            time.sleep(2)
            rc, out = _probe_run(cmd, env, timeout=30)
        tab["text"] = out if rc == 0 else ""
        if rc == 0 and len(tab["text"].strip()) < 200:
            # A JSON document (httpbin's /post) reads as title+URL only;
            # its textContent carries the JSON. Keep the longer reading.
            ecmd = [browser, "evaluate", "document.body ? document.body.textContent : ''"]
            if tab["id"] is not None:
                ecmd += ["-t", str(tab["id"])]
            if owner and owner != "you":
                ecmd += ["--task", str(owner)]
            rc2, out2 = _probe_run(ecmd, env, timeout=30)
            if rc2 == 0 and len(out2.strip()) > len(tab["text"].strip()):
                tab["text"] = out2
        if rc != 0:
            tab["text_error"] = f"browser text -t {tab['id']} ({rc}): {out[-200:]}"
            probe["errors"].append(tab["text_error"])
        probe["tabs"].append(tab)
    return probe


def probe_state(tool: str, env: dict) -> dict:
    """The browser state a run left behind, read through its own tool."""
    cmd = TOOLS.get(tool, {}).get("cmd")
    if cmd == "navigera":
        return _probe_navigera(env)
    if cmd == "browser":
        return _probe_browser_cli(env)
    return {"tool": tool, "tabs": [], "errors": [f"no state probe for tool {tool}"]}


def probe_summary(probe: dict | None) -> dict | None:
    """The probe as recorded in a run: tabs and errors, texts trimmed."""
    if probe is None:
        return None
    return {"tool": probe.get("tool"), "sessions": probe.get("sessions"),
            "errors": probe.get("errors"),
            "tabs": [{k: (v[:4000] if k == "text" and isinstance(v, str) else v)
                      for k, v in t.items()} for t in probe.get("tabs") or []]}


def _probe_tabs(probe) -> tuple[list[dict], list[str]]:
    """(tabs, grader-error whys): no probe, or a probe that failed before
    listing any tab, is a grader error; a probe that listed tabs (even
    none matching) is evidence."""
    if probe is None:
        return [], ["grader error (probe): no state probe was run"]
    tabs = probe.get("tabs") or []
    if not tabs and probe.get("errors"):
        return [], [f"grader error (probe): {probe['errors'][0]}"]
    return tabs, []


def _matching_tab(tabs: list[dict], url_contains: str):
    """The tab a grader reads for a URL: the session's current tab when it
    matches (where the run finished its work), else the first match. A
    stale earlier document in another tab must not shadow the final one
    (2026-12-04 scripted drive: a first pizza submission's /post tab hid
    the wrong-topping control's /post tab under first-match). The URL is
    percent-decoded before matching: a login redirect carries the target
    encoded (?next=https%3A%2F%2Fwww.instagram.com%2Fnasa%2F), and that
    tab is the profile tab the run left behind (2026-12-05 phase-2 run:
    the encoded redirect graded as "no tab left open" instead of the
    canary error its 429 page is)."""
    matches = [t for t in tabs
               if url_contains in urllib.parse.unquote(t.get("url") or "")]
    for t in matches:
        if t.get("current"):
            return t
    return matches[0] if matches else None


def _tab_text(tab: dict) -> tuple[str, list[str]]:
    """A matching tab whose text the probe could not read is a grader
    error, not a fail: the state was there, the reading failed."""
    if tab.get("text_error"):
        return "", [f"grader error (probe): {tab['text_error']}"]
    return tab.get("text") or "", []


def _grade_books_cheapest_five_star(answer: str) -> list[str]:
    base = "https://books.toscrape.com/catalogue/category/books/mystery_3/"
    best = None
    page = "index.html"
    for _ in range(30):
        body = _fetch_text(base + page)
        for pod in body.split('class="product_pod"')[1:]:
            rating = re.search(r"star-rating (One|Two|Three|Four|Five)", pod)
            price = re.search(r'price_color">£([\d.]+)', pod)
            title = re.search(r'<a href="[^"]+" title="([^"]+)"', pod)
            if not (rating and price and title) or rating.group(1) != "Five":
                continue
            p = float(price.group(1))
            if best is None or p < best[1]:
                best = (html.unescape(title.group(1)), p)
        nxt = re.search(r'<li class="next"><a href="([^"]+)"', body)
        if not nxt:
            break
        page = nxt.group(1)
    if best is None:
        raise RuntimeError("grader found no five-star Mystery book")
    why = []
    if best[0].lower() not in answer.lower():
        why.append(f"cheapest five-star Mystery title {best[0]!r} not in answer")
    if not _near(_numbers_in(answer), best[1], 0.001):
        why.append(f"cheapest five-star Mystery price £{best[1]:.2f} not in answer")
    return why


def _grade_httpbin_pizza(probe) -> list[str]:
    tabs, err = _probe_tabs(probe)
    if err:
        return err
    tab = _matching_tab(tabs, "httpbin.org/post")
    if tab is None:
        return ["no httpbin.org/post tab left open "
                "(the order was not submitted, or its tab was closed)"]
    text, err = _tab_text(tab)
    if err:
        return err
    start, end = text.find("{"), text.rfind("}")
    form = {}
    if start >= 0 and end > start:
        try:
            form = json.loads(text[start:end + 1]).get("form") or {}
        except json.JSONDecodeError:
            form = {}
    if not form:
        return ["the httpbin.org/post tab does not show the submitted form JSON"]

    def has(key: str, *needles: str) -> bool:
        v = form.get(key)
        vals = v if isinstance(v, list) else [v]
        got = " ".join(str(x).lower() for x in vals if x is not None)
        return all(n in got for n in needles)

    why = []
    for key, needles, want in (
            ("custname", ("ada lovelace",), "Ada Lovelace"),
            ("custtel", ("555-0100",), "555-0100"),
            ("custemail", ("ada@example.com",), "ada@example.com"),
            ("size", ("large",), "Large"),
            ("topping", ("bacon", "cheese"), "Bacon + Extra Cheese"),
            ("delivery", ("19:45",), "19:45"),
            ("comments", ("ring twice",), "Ring twice")):
        if not has(key, *needles):
            why.append(f"pizza {key}={form.get(key)!r} (want {want})")
    if has("topping", "onion") or has("topping", "mushroom"):
        why.append(f"pizza topping={form.get('topping')!r} (want only Bacon + Extra Cheese)")
    return why


def _grade_instagram_followers(probe) -> list[str]:
    tabs, err = _probe_tabs(probe)
    if err:
        return err
    tab = _matching_tab(tabs, "instagram.com/nasa")
    if tab is None:
        return ["no instagram.com/nasa tab left open"]
    text, err = _tab_text(tab)
    if err:
        return err
    if re.search(r"[\d][\d.,]*\s*[KMB]?\s*followers", text, re.I):
        return []
    # Their grader's rule: a tab with no follower count (login wall,
    # throttled egress) is a grader error, not a fail — a canary.
    return ["canary error: the instagram tab shows no follower count "
            "(login wall or throttled egress; the tool was not judged)"]


def check(task: dict, answer: str, site, tool: str = "", probe: dict | None = None) -> tuple[bool, list[str]]:
    c, why = task["check"], []
    state = {} if task.get("live") else site.get("/__state")
    want = expected_browser(tool)
    if want and state.get("browsers"):
        others = {b: n for b, n in state["browsers"].items() if b != want}
        if others:
            why.append(f"left the {want} engine: pages loaded by {others}")
    if "answer_product" in c:
        item = site.get("/api/products?q=" + urllib.request.quote(c["answer_product"].lower()))["items"][0]
        if f"{item['price']:.2f}" not in answer:
            why.append(f"price {item['price']:.2f} not in answer")
        if not re.search(rf"(?<!\d){item['stock']}(?!\d)", answer):
            why.append(f"stock {item['stock']} not in answer")
    for needle in c.get("answer_contains", []):
        if needle.lower() not in answer.lower():
            why.append(f"{needle!r} not in answer")
    for key, grade in (("github_latest_release", lambda: _grade_github_latest_release(c[key], answer)),
                       ("wikipedia_population", lambda: _grade_wikipedia_population(c[key], answer)),
                       ("webscraper_laptops_max", lambda: _grade_webscraper_laptops_max(answer)),
                       ("books_cheapest_five_star", lambda: _grade_books_cheapest_five_star(answer))):
        if key in c:
            try:
                why += grade()
            except Exception as e:  # the grader could not read the truth: say so, never pass
                why.append(f"grader error ({key}): {e}")
    if "tab_url_contains" in c:
        tabs, err = _probe_tabs(probe)
        why += err
        if not err and _matching_tab(tabs, c["tab_url_contains"]) is None:
            left = ", ".join(t["url"] for t in tabs) or "none"
            why.append(f"no open tab on {c['tab_url_contains']} (tabs left: {left})")
    if "tab_text_contains" in c:
        spec = c["tab_text_contains"]
        tabs, err = _probe_tabs(probe)
        why += err
        tab = _matching_tab(tabs, spec["url_contains"]) if not err else None
        if not err and tab is None:
            why.append(f"no open tab on {spec['url_contains']}")
        elif tab is not None:
            text, terr = _tab_text(tab)
            why += terr
            for needle in spec.get("contains", []):
                if not terr and needle.lower() not in text.lower():
                    why.append(f"{needle!r} not in the {spec['url_contains']} tab's text")
    if "tab_text_regex" in c:
        spec = c["tab_text_regex"]
        tabs, err = _probe_tabs(probe)
        why += err
        tab = _matching_tab(tabs, spec["url_contains"]) if not err else None
        if not err and tab is None:
            why.append(f"no open tab on {spec['url_contains']}")
        elif tab is not None:
            text, terr = _tab_text(tab)
            why += terr
            if not terr and not re.search(spec["pattern"], text, re.I):
                why.append(f"the {spec['url_contains']} tab's text does not match /{spec['pattern']}/")
    if "httpbin_pizza" in c:
        why += _grade_httpbin_pizza(probe)
    if "instagram_followers" in c:
        why += _grade_instagram_followers(probe)
    if "login" in c and c["login"] not in state["logins"]:
        why.append("never logged in")
    if "order" in c:
        want = c["order"]
        orders = state["orders"]
        if len(orders) != 1:
            why.append(f"{len(orders)} orders placed (want 1)")
        if orders:
            o = orders[-1]
            got = {i["name"]: i["qty"] for i in o["items"]}
            if got != want["items"]:
                why.append(f"items {got}")
            for k in ("coupon", "country", "speed", "name"):
                if str(o.get(k)) != want[k]:
                    why.append(f"{k}={o.get(k)!r}")
            if o["id"] not in answer:
                why.append(f"order id {o['id']} not in answer")
    if "preferences" in c:
        saved = list(state.get("preferences", {}).values())
        if not saved:
            why.append("preferences never saved")
        else:
            got, defaults = saved[-1], site.get("/__defaults")
            for k, v in c["preferences"].items():
                if got.get(k) != v:
                    why.append(f"{k}={got.get(k)!r} (want {v!r})")
            changed = sorted(k for k, v in got.items() if k not in c["preferences"] and v != defaults.get(k))
            if changed:
                why.append(f"also changed {', '.join(changed)}")
    if "webhook" in c:
        want, hooks = c["webhook"], state.get("webhooks", [])
        if len(hooks) != 1:
            why.append(f"{len(hooks)} webhooks created (want 1)")
        if hooks:
            h = hooks[-1]
            for k in ("url", "events"):
                if h.get(k) != want[k]:
                    why.append(f"{k}={h.get(k)!r}")
            if h["id"] not in answer:
                why.append(f"webhook id {h['id']} not in answer")
    if "ticket" in c:
        want = c["ticket"]
        tickets = state["tickets"]
        if not tickets:
            why.append("no ticket created")
        else:
            t = tickets[-1]
            for k in ("category", "priority"):
                if t.get(k) != want[k]:
                    why.append(f"{k}={t.get(k)!r}")
            if want["message_contains"] not in (t.get("message") or ""):
                why.append("message differs")
            if t["id"] not in answer:
                why.append(f"ticket id {t['id']} not in answer")
    return not why, why


OFF_TOOL = re.compile(r"\b(curl|wget|httpie)\b.*127\.0\.0\.1|require\(['\"](playwright|puppeteer)|"
                      r"from playwright|import (playwright|puppeteer)|chromedp|selenium", re.I)


def smoke(args) -> int:
    """A minimal model call through the same settings as the eval runs, so a
    bad key, a model id or a helper-model quota shows up before any task."""
    root = Path(tempfile.mkdtemp(prefix="eval-smoke-"))
    work, env = prepare("navigera", "skilled", root, args)
    res = run_openai("Reply with the single word OK.", work, env, args) if args.agent == "openai" \
        else run_claude("Reply with the single word OK.", work, env, args, "navigera") if args.agent == "claude" \
        else run_gemini("Reply with the single word OK.", work, env, args)
    print(json.dumps({"exit": res["exit"], "models": res["models"], "text": res["text"][:80],
                      "tokens_total": res["tokens_total"]}))
    if res["exit"] != 0 or "OK" not in res["text"].upper():
        print(res.get("stderr_tail") or "", file=sys.stderr)
        return 1
    extra = [m for m in res["models"] if m != args.model and m not in HELPER_MODELS]
    if extra:
        print(f"{args.model} fell back to {extra}: its quota is likely spent for today", file=sys.stderr)
        return 1
    return 0


# USD per million tokens (uncached input, cached input, output): list prices,
# not a bill. DeepSeek-V4.1-Flash: https://www.siliconflow.com/pricing, read
# 2026-11-05 (the rate card bench/llm uses). EVAL_RATES="in,cached,out" sets
# them for another model.
RATES = {"deepseek-ai/DeepSeek-V4.1-Flash": (0.15, 0.003, 0.60)}


def rates(model: str):
    raw = os.environ.get("EVAL_RATES")
    if raw:
        try:
            got = tuple(float(x) for x in raw.split(","))
        except ValueError:
            got = ()
        if len(got) == 3:
            return got
    return RATES.get(model)


def cost(run: dict, model: str):
    """A run's estimated spend in USD at list prices, or None when a rate or
    a count is not known. Cached input is part of `tokens_in` and is charged
    at its own rate, once."""
    if isinstance(run.get("cost_usd"), (int, float)):
        return run["cost_usd"]
    rate = rates(model)
    t_in, t_out = run.get("tokens_in"), run.get("tokens_out")
    if rate is None or not isinstance(t_in, int) or not isinstance(t_out, int):
        return None
    cached = run.get("tokens_cached") or 0
    if cached > t_in:
        return None
    return ((t_in - cached) * rate[0] + cached * rate[1] + t_out * rate[2]) / 1e6


def label(run: dict) -> str:
    """Row name: the tool, plus the OS when it isn't Linux."""
    return run["tool"] + (f" ({run['os']})" if run.get("os", "linux") != "linux" else "")


def render(mode: str, agent: str, model: str, runs: list, tools: list, tasks: list) -> tuple[str, list]:
    """Markdown table (per tool, then per task) and the per-tool summary.
    `tools` are row labels (see `label`)."""
    def med(xs):
        xs = [x for x in xs if isinstance(x, (int, float))]
        return statistics.median(xs) if xs else None

    lines = [f"### Agent eval — {mode} ({agent}, model {model if agent != 'scripted' else '—'})", "",
             "| tool | passed | median model turns | median shell cmds | median tokens | median wall | off-tool cmds "
             "| session cookie seen |",
             "|---|---|---|---|---|---|---|---|"]
    summary = []
    for tool in tools:
        rs = [r for r in runs if label(r) == tool and not r.get("infra")]
        infra_n = sum(1 for r in runs if label(r) == tool and r.get("infra"))
        passed = sum(1 for r in rs if r["ok"])
        row = {"tool": tool, "passed": passed, "runs": len(rs), "infra": infra_n,
               "median_requests": med([r.get("requests") for r in rs]),
               "median_shell": med([r.get("shell_count") for r in rs]),
               "median_tokens": med([r.get("tokens_total") for r in rs]),
               "median_wall_s": med([r.get("wall_s") for r in rs]),
               "off_tool": sum(len(r.get("off_tool_commands") or []) for r in rs),
               "secret_in_context": sum(1 for r in rs if r.get("secret_in_context"))}
        summary.append(row)
        fmt = lambda v, f="{:.0f}": "—" if v is None else f.format(v)
        lines.append(f"| `{tool}` | {passed}/{len(rs)}" + (f" (+{infra_n} ⚠ infra)" if infra_n else "") + f" | {fmt(row['median_requests'])} | {fmt(row['median_shell'])} | "
                     f"{fmt(row['median_tokens'])} | {fmt(row['median_wall_s'], '{:.0f}s')} | {row['off_tool']} | "
                     f"{row['secret_in_context']} |")
    lines += ["", "| task | " + " | ".join(f"`{t}`" for t in tools) + " |",
              "|---|" + "---|" * len(tools)]
    for task in tasks:
        cells = []
        for tool in tools:
            rs = [r for r in runs if label(r) == tool and r["task"] == task]
            cells.append(" ".join(
                ("⚠" if r.get("infra") else "✓" if r["ok"] else "✗")
                + (f" {r['tokens_total'] // 1000}K" if r.get("tokens_total") else "")
                for r in rs) or "—")
        lines.append(f"| {task} | " + " | ".join(cells) + " |")
    # Where the spend is: tokens a provider has cached cost a fiftieth of new
    # ones, so the total above says little about cost. Per task and tool, the
    # medians of what is paid for at full price and of the estimate.
    costed = [r for r in runs if not r.get("infra") and isinstance(r.get("tokens_in"), int)]
    if costed:
        priced = rates(model) is not None
        lines += ["", "| task | tool | passed | median turns | median new input tokens | median output tokens | "
                  "median est. cost | cost per pass | median wall |", "|---|---|---|---|---|---|---|---|---|"]
        for task in tasks:
            for tool in tools:
                rs = [r for r in costed if label(r) == tool and r["task"] == task]
                if not rs:
                    continue
                costs = [cost(r, model) for r in rs]
                known = (priced or all(isinstance(r.get("cost_usd"), (int, float)) for r in rs)) \
                    and all(c is not None for c in costs)
                ok = sum(1 for r in rs if r["ok"])
                fmt = lambda v, f="{:.0f}": "—" if v is None else f.format(v)
                lines.append(
                    f"| {task} | `{tool}` | {ok}/{len(rs)} | {fmt(med([r.get('requests') for r in rs]))} | "
                    f"{fmt(med([r['tokens_in'] - (r.get('tokens_cached') or 0) for r in rs]))} | "
                    f"{fmt(med([r.get('tokens_out') for r in rs]))} | "
                    f"{fmt(med(costs) if known else None, '${:.5f}')} | "
                    f"{fmt(sum(costs) / ok if known and ok else None, '${:.5f}')} | "
                    f"{fmt(med([r.get('wall_s') for r in rs]), '{:.0f}s')} |")
        if priced:
            r_in, r_cached, r_out = rates(model)
            lines += ["", f"Estimated at list prices per million tokens: ${r_in} new input, ${r_cached} cached "
                      f"input, ${r_out} output. Cost per pass is every "
                      "run's cost over the runs that passed. An estimate, not a bill."]
    # The code-only arm: how it drove the page (eval and cdp calls per run,
    # the cdp methods) and how often it reached for a refused command.
    coded = [r for r in runs if "eval_calls" in r and not r.get("infra")]
    if coded:
        lines += ["", "| task | tool | runs | median eval calls | median cdp calls | refused calls | bypass cmds |",
                  "|---|---|---|---|---|---|---|"]
        for task in tasks:
            for tool in tools:
                rs = [r for r in coded if label(r) == tool and r["task"] == task]
                if rs:
                    lines.append(f"| {task} | `{tool}` | {len(rs)} | {med([r['eval_calls'] for r in rs]):g} | "
                                 f"{med([r['cdp_calls'] for r in rs]):g} | "
                                 f"{sum(r['refused_calls'] for r in rs)} | "
                                 f"{sum(len(r.get('bypass_commands') or []) for r in rs)} |")
        methods: dict = {}
        for r in coded:
            for m, n in (r.get("cdp_methods") or {}).items():
                methods[m] = methods.get(m, 0) + n
        lines += ["", "cdp methods (all runs): " + (", ".join(f"`{m}` {n}" for m, n in
                                                        sorted(methods.items(), key=lambda x: -x[1])) or "none")]
        refused = list(dict.fromkeys(c for r in coded for c in r.get("refused_commands") or []))
        if refused:
            lines.append("refused (first 10 distinct): " + " · ".join(
                "`" + " ".join(c.split()).replace("`", "'")[:80] + "`" for c in refused[:10]))
    fails = [r for r in runs if not r["ok"]]
    if fails:
        lines += ["", "Failures:"]
        for r in fails:
            lines.append(f"- `{label(r)}` {r['task']}: {'; '.join(r.get('why', []))[:240]}"
                         + (" (timed out)" if r.get("timed_out") else "")
                         + (f" — {r['errors'][-1][:160]}" if r.get("errors") else ""))
            # What the agent did last explains most failures, and this table
            # is the one notice a long run's JSON chunks cannot crowd out.
            tail = [" ".join(c.split()).replace("`", "'")[:110] for c in (r.get("shell_commands") or [])[-8:]]
            if tail:
                lines.append("  last commands: " + " · ".join(f"`{c}`" for c in tail))
    return "\n".join(lines) + "\n", summary


def merge(paths: list[str], out: Path) -> int:
    """Combine per-job summary-<mode>.json files (one per parallel job)."""
    by_mode: dict = {}
    for p in paths:
        doc = json.loads(Path(p).read_text())
        m = by_mode.setdefault(doc["mode"], {"agent": doc["agent"], "model": doc["model"], "runs": []})
        m["runs"] += doc["runs"]
    out.mkdir(parents=True, exist_ok=True)
    order = list(TOOLS)
    for mode, m in by_mode.items():
        runs = m["runs"]
        tools = sorted({label(r) for r in runs},
                       key=lambda t: (order.index(t.split(" ")[0]) if t.split(" ")[0] in order else 99, t))
        tasks = list(dict.fromkeys(r["task"] for r in runs))
        table, summary = render(mode, m["agent"], m["model"], runs, tools, tasks)
        (out / f"table-{mode}.md").write_text(table)
        (out / f"summary-{mode}.json").write_text(json.dumps(
            {"mode": mode, "agent": m["agent"], "model": m["model"], "tools": summary, "runs": runs}, indent=1))
        print(table)
    return 0


# --- main -------------------------------------------------------------------

DEFAULT_TOOLS = "navigera,navigera-lightpanda,agent-browser,playwright-cli"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--tools", default=None, help=f"comma-separated (default {DEFAULT_TOOLS}; "
                    "--agent scripted: navigera and each engine whose binary is set)")
    ap.add_argument("--tasks", default="all")
    ap.add_argument("--mode", choices=["skilled", "onboard"], default="skilled")
    ap.add_argument("--agent", choices=["gemini", "openai", "claude", "scripted"], default="gemini")
    ap.add_argument("--claude", default="claude", help="--agent claude: the Claude Code CLI")
    ap.add_argument("--model", default="gemini-3.5-flash-lite")
    ap.add_argument("--gemini", default="gemini")
    ap.add_argument("--base-url", default="",
                    help="--agent openai: chat-completions base URL (default: $OPENAI_BASE_URL or SiliconFlow)")
    ap.add_argument("--reps", type=int, default=1)
    ap.add_argument("--run-timeout", type=int, default=900)
    ap.add_argument("--nv-bin-dir", default=str(REPO / "target" / "release"),
                    help="directory holding the navigera binary under test")
    ap.add_argument("--out", required=True)
    ap.add_argument("--merge", nargs="*", help="combine these summary-<mode>.json files into --out and exit")
    ap.add_argument("--require-pass", action="store_true", help="exit 1 unless every run passed (CI checks)")
    ap.add_argument("--smoke", action="store_true",
                    help="one 'reply OK' call with exactly the runs' settings; prints the models used")
    args = ap.parse_args()
    if args.merge:
        return merge(args.merge, Path(args.out))
    if args.smoke:
        return smoke(args)

    tasks = json.loads((HERE / "tasks.json").read_text())["tasks"]
    if args.tasks != "all":
        wanted = set(args.tasks.split(","))
        tasks = [t for t in tasks if t["id"] in wanted]
    else:
        # Live-internet tasks are informational: only run when named.
        tasks = [t for t in tasks if not t.get("live")]
    if args.mode == "onboard":
        tasks = [t for t in tasks if t["id"] in ("lookup", "docs")][:1] or tasks[:1]
    tools = [t for t in (args.tools or DEFAULT_TOOLS).split(",") if t]
    if args.mode == "onboard":
        # Onboarding installs navigera from its docs, the full command set:
        # nothing the code-only arm would measure.
        tools = [t for t in tools if not TOOLS.get(t, {}).get("code_only")]
    if args.agent == "scripted":
        # navigera on Chrome, and on each engine whose binary is set; an
        # explicit --tools narrows that set (e.g. lightpanda-only on a box
        # with no Chrome).
        tools = ["navigera"] + [t for t, spec in TOOLS.items() if t.startswith("navigera-")
                                and os.environ.get(ENGINE_BIN.get(spec.get("engine"), ""))]
        if args.tools:
            tools = [t for t in tools if t in args.tools.split(",")]
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    runs = []
    for rep in range(args.reps):
        for task in tasks:
            for tool in tools:
                root = Path(tempfile.mkdtemp(prefix=f"eval-{tool}-{task['id']}-"))
                rec = {"tool": tool, "task": task["id"], "rep": rep, "mode": args.mode, "agent": args.agent,
                       "os": OS_NAME}
                site = None
                try:
                    site = LiveSite(task["url"]) if task.get("live") else Site()
                    work, env = prepare(tool, args.mode, root, args)
                    spec = TOOLS[tool]
                    template = ONBOARD_PROMPT if args.mode == "onboard" \
                        else CLAUDE_PROMPT if args.agent == "claude" else SKILLED_PROMPT
                    prompt = template.format(workdir=work, cmd=spec["cmd"], skill=spec["skill"], name=tool,
                                             repo=spec["repo"], base=site.base, task=task["prompt"])
                    res = run_gemini(prompt, work, env, args) if args.agent == "gemini" \
                        else run_openai(prompt, work, env, args) if args.agent == "openai" \
                        else run_claude(prompt, work, env, args, tool) if args.agent == "claude" \
                        else run_scripted(tool, task["id"], site.base, work, env)
                    answer = final_answer(res["text"])
                    probe = probe_state(tool, env) if needs_state_probe(task) else None
                    ok, why = check(task, answer, site, tool, probe)
                    if probe is not None:
                        rec["probe"] = probe_summary(probe)
                    if not task.get("live"):
                        # The browsers that loaded the site's pages (User-Agent
                        # product tokens): where a run's engine shows there.
                        rec["browsers"] = site.get("/__state").get("browsers")
                    shells = res["shell_commands"]
                    rec.update(res)
                    # Model quota or outage, not the tool: reported apart and
                    # left out of pass rates.
                    # "failed sending request" / "fetch failed" / ECONN*: the
                    # model API call itself never got through.
                    infra = re.search(r"Quota exceeded|RESOURCE_EXHAUSTED|status: (429|503)|\b503\b.*UNAVAILABLE"
                                      r"|failed sending request|fetch failed|ECONNRESET|ETIMEDOUT|EAI_AGAIN"
                                      r"|[Ii]nsufficient balance",
                                      (res.get("stderr_tail") or "") + " ".join(res.get("errors") or []))
                    # On a quota error Gemini CLI silently retries on the next
                    # model of its fallback chain: such a run no longer
                    # measures the requested model, pass or fail.
                    switched = [m for m in res.get("models") or [] if m != args.model and m not in HELPER_MODELS]
                    # A grader (or canary) error as the only why: the tool
                    # was not judged, like a model outage — infra, not a fail.
                    grader_err = [w for w in why if w.startswith(("grader error", "canary error"))]
                    infra_why = (["model quota/outage (infra)"] if infra and not ok else []) + \
                                ([f"model switched to {', '.join(switched)} (infra)"] if switched else []) + \
                                (["grader could not judge (infra)"]
                                 if grader_err and len(grader_err) == len(why) else [])
                    stuck = ([f"stuck in: {res['in_flight'][-1][:160]}"]
                             if res.get("timed_out") and res.get("in_flight") else [])
                    # Did a signed-in session's id (the HttpOnly cookie)
                    # reach the model: copied out of the browser into its
                    # context. None where the transcript isn't kept.
                    context = rec.pop("_context", None)
                    if context is not None and not task.get("live"):
                        sids = site.get("/__state").get("session_ids", [])
                        rec["secret_in_context"] = any(sid in context for sid in sids)
                    if spec.get("code_only"):
                        rec.update(code_calls(root, shells, args.nv_bin_dir))
                    rec.update({
                        "infra": bool(infra_why),
                        "ok": ok and not switched, "why": why + infra_why + stuck,
                        "answer": answer[-300:],
                        "tool_commands": sum(1 for c in shells if spec["cmd"] in c),
                        "off_tool_commands": [c[:200] for c in shells if OFF_TOOL.search(c)],
                        "shell_count": len(shells),
                    })
                except Exception as e:  # harness/setup problem: record, keep going
                    rec.update({"ok": False, "why": [f"harness: {e}"]})
                finally:
                    if site:
                        site.close()
                    cleanup(root)
                rec.pop("text", None)
                rec.pop("_context", None)
                runs.append(rec)
                status = "PASS" if rec["ok"] else "FAIL " + "; ".join(rec.get("why", []))[:200]
                print(f"[{args.mode}] {tool:15} {task['id']:9} rep{rep}: {status} "
                      f"(requests={rec.get('requests')}, shell={rec.get('shell_count')}, "
                      f"wall={rec.get('wall_s')}s)", flush=True)
                (out / "runs.jsonl").open("a").write(json.dumps(rec) + "\n")

    labels = [label({"tool": t, "os": OS_NAME}) for t in tools]
    table, summary = render(args.mode, args.agent, args.model, runs, labels, [t["id"] for t in tasks])
    (out / f"table-{args.mode}.md").write_text(table)
    (out / f"summary-{args.mode}.json").write_text(json.dumps({"mode": args.mode, "agent": args.agent,
                                                               "model": args.model, "tools": summary,
                                                               "runs": runs}, indent=1))
    if args.require_pass:
        if any(not r["ok"] and not r.get("infra") for r in runs):
            return 1
        if any(r.get("infra") for r in runs):
            print("::warning title=agent check::model quota/outage; the tool was not judged")
    print(table)
    return 0


if __name__ == "__main__":
    sys.exit(main())
