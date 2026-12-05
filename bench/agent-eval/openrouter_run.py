#!/usr/bin/env python3
"""Agent eval with an OpenAI-compatible driver: two models, one harness.

The same eval as run.py — same site (bench/site/server.py), same tasks
(bench/agent-eval/tasks.json), same skilled workspace and skill, same
prompt, same checks — with the Gemini CLI swapped for a direct
chat-completions loop against OpenRouter. The model gets one tool,
run_shell_command (the shell tool the Gemini harness gives the agent),
and drives the browser tool named by --tool through it: plain navigera
(Chrome), navigera-lightpanda, navigera-obscura, navigera-moli,
navigera-shell, agent-browser (on Chrome, or on its Lightpanda
engine), or browser-cli (attached to a Chrome prepare starts).

  openrouter_run.py --tool navigera-lightpanda \
                    --models deepseek/deepseek-v4.1-flash,inception/mercury-3 \
                    --tasks lookup,support --reps 1 --out out/openrouter

Each run's record carries the model, task, rep, pass/fail (run.py's
check, unchanged), model turns, prompt/completion/cached tokens, the
cost OpenRouter reports in each response's usage, and wall time. The
models alternate who runs first per task and rep, so going first
cannot favour one of them. A run stops at 40 model turns (the Gemini
settings' maxSessionTurns), at --run-timeout, or after the same
command fails three times in a row.

Key: OPENROUTER_API_KEY in the environment.
"""
import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import types
import urllib.error
import urllib.request
from pathlib import Path

# navigera prints compact output by default; this reads its JSON lines.
os.environ.setdefault("NAVIGERA_OUTPUT", "json")

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import run as evalrun  # noqa: E402  the eval's site, setup, prompt and checks

API = "https://openrouter.ai/api/v1/chat/completions"
DEFAULT_MODELS = "deepseek/deepseek-v4.1-flash,inception/mercury-3"

SHELL_TOOL = [{
    "type": "function",
    "function": {
        "name": "run_shell_command",
        "description": "Run a shell command in the workspace and return its output.",
        "parameters": {
            "type": "object",
            "properties": {"command": {"type": "string", "description": "The command to run"}},
            "required": ["command"],
        },
    },
}]

MAX_TURNS = 40        # GEMINI_SETTINGS' model.maxSessionTurns in run.py
SHELL_TIMEOUT = 240   # GEMINI_SETTINGS' tools.shell.inactivityTimeout
REPEAT_LIMIT = 3      # the same command failing this many times in a row ends the run
OUTPUT_TAIL = 12000   # chars of a command's output handed back to the model


def chat(key: str, model: str, messages: list) -> tuple[dict, int]:
    """One model call; returns (response, http attempts). 429/5xx and
    network errors retry with backoff: a rate limit is not an answer."""
    body = {"model": model, "messages": messages, "tools": SHELL_TOOL,
            "tool_choice": "auto", "usage": {"include": True}}
    data = json.dumps(body).encode()
    last = None
    for attempt in range(4):
        req = urllib.request.Request(API, data=data, method="POST")
        req.add_header("Content-Type", "application/json")
        req.add_header("Authorization", f"Bearer {key}")
        try:
            with urllib.request.urlopen(req, timeout=300) as r:
                return json.loads(r.read().decode()), attempt + 1
        except urllib.error.HTTPError as e:
            try:
                detail = e.read().decode()[:300]
            except Exception:
                detail = ""
            last = f"HTTP {e.code}: {detail}"
            if e.code not in (429, 500, 502, 503, 504):
                break
        except Exception as e:  # URLError, timeout, bad JSON
            last = f"{type(e).__name__}: {e}"
        time.sleep(5 * (attempt + 1))
    raise RuntimeError(last or "request failed")


def run_shell(command: str, work: Path, env: dict) -> tuple[int | None, str]:
    try:
        p = subprocess.run(command, shell=True,
                           executable=None if os.name == "nt" else "/bin/bash",
                           cwd=work, env=env, capture_output=True, text=True,
                           encoding="utf-8", errors="replace", timeout=SHELL_TIMEOUT)
        return p.returncode, (p.stdout or "") + (p.stderr or "")
    except subprocess.TimeoutExpired as e:
        out = e.stdout if isinstance(e.stdout, str) else ""
        return None, out + f"\n[command timed out after {SHELL_TIMEOUT}s]"


def tool_text(rc: int | None, out: str) -> str:
    if len(out) > OUTPUT_TAIL:
        out = "[output truncated to the last chars]\n" + out[-OUTPUT_TAIL:]
    return (f"Exit code: {rc}\n" if rc is not None else "") + out


def run_agent(key: str, model: str, prompt: str, work: Path, env: dict, args) -> dict:
    messages = [{"role": "user", "content": prompt}]
    started = time.time()
    deadline = started + args.run_timeout
    turns = attempts = 0
    tokens_in = tokens_out = tokens_cached = 0
    cost, cost_seen = 0.0, False
    text_parts, commands, errors, outputs = [], [], [], []
    timed_out, stuck = False, None
    last_cmd, repeat = None, 0
    while turns < MAX_TURNS:
        if time.time() > deadline:
            timed_out = True
            break
        try:
            resp, n = chat(key, model, messages)
        except RuntimeError as e:
            errors.append(str(e))
            break
        attempts += n
        turns += 1
        usage = resp.get("usage") or {}
        tokens_in += usage.get("prompt_tokens") or 0
        tokens_out += usage.get("completion_tokens") or 0
        tokens_cached += (usage.get("prompt_tokens_details") or {}).get("cached_tokens") or 0
        if usage.get("cost") is not None:
            cost += usage["cost"]
            cost_seen = True
        choices = resp.get("choices") or []
        if not choices:
            errors.append("response had no choices")
            break
        msg = choices[0].get("message") or {}
        messages.append(msg)
        if msg.get("content"):
            text_parts.append(msg["content"])
        calls = msg.get("tool_calls") or []
        if not calls:
            break  # a plain reply ends the run
        for call in calls:
            fn = call.get("function") or {}
            cmd = ""
            try:
                cmd = json.loads(fn.get("arguments") or "{}").get("command", "")
            except json.JSONDecodeError:
                pass
            if fn.get("name") != "run_shell_command" or not cmd:
                messages.append({"role": "tool", "tool_call_id": call.get("id"),
                                 "content": 'Error: call run_shell_command with a JSON '
                                            'object {"command": "..."}.'})
                continue
            commands.append(cmd)
            rc, out = run_shell(cmd, work, env)
            result_text = tool_text(rc, out)
            outputs.append(result_text)
            messages.append({"role": "tool", "tool_call_id": call.get("id"),
                             "content": result_text})
            if rc:
                repeat = repeat + 1 if cmd == last_cmd else 1
                last_cmd = cmd
                if repeat >= REPEAT_LIMIT:
                    stuck = f"stuck: same command failed {REPEAT_LIMIT} times in a row: {cmd[:160]}"
            else:
                last_cmd, repeat = None, 0
        if stuck:
            break
    return {
        "exit": 0 if not errors else 1, "timed_out": timed_out,
        "wall_s": round(time.time() - started, 1),
        "text": "".join(text_parts), "shell_commands": commands,
        "outputs": outputs,
        "requests": turns, "api_attempts": attempts,
        "tokens_in": tokens_in, "tokens_out": tokens_out,
        "tokens_cached": tokens_cached, "tokens_total": tokens_in + tokens_out,
        "cost_usd": round(cost, 6) if cost_seen else None,
        "errors": errors[-3:], "stuck": stuck,
    }


def tool_version(spec: dict, env: dict) -> str:
    """The tool build this run actually drove, from the tool itself."""
    try:
        out = subprocess.run([evalrun.exe(spec["cmd"], env), "--version"],
                             env=env, capture_output=True, text=True, timeout=30)
        return (out.stdout or out.stderr).strip().splitlines()[0] if (out.stdout or out.stderr).strip() else "unknown"
    except Exception:
        return "unknown"


def render(tool: str, models: list, runs: list) -> str:
    lines = [f"### OpenRouter head-to-head — skilled ({tool})", "",
             "| model | task | rep | result | turns | shell cmds | in tok | cached | out tok | cost | wall |",
             "|---|---|---|---|---|---|---|---|---|---|---|"]
    for r in runs:
        result = "✓" if r["ok"] else ("⚠ infra" if r.get("infra") else "✗")
        cost = f"${r['cost_usd']:.4f}" if r.get("cost_usd") is not None else "—"
        lines.append(f"| `{r['model']}` | {r['task']} | {r['rep']} | {result} | {r.get('requests') or '—'} | "
                     f"{r.get('shell_count') or '—'} | {r.get('tokens_in') or '—'} | {r.get('tokens_cached') or '—'} | "
                     f"{r.get('tokens_out') or '—'} | {cost} | {r.get('wall_s') or '—'}s |")
    lines += ["", "| model | passed | turns | tokens | cost | wall |", "|---|---|---|---|---|---|"]
    for m in models:
        rs = [r for r in runs if r["model"] == m]
        if not rs:
            continue
        cost = sum(r["cost_usd"] for r in rs if r.get("cost_usd") is not None)
        lines.append(f"| `{m}` | {sum(1 for r in rs if r['ok'])}/{len(rs)} | "
                     f"{sum(r.get('requests') or 0 for r in rs)} | {sum(r.get('tokens_total') or 0 for r in rs)} | "
                     f"${cost:.4f} | {sum(r.get('wall_s') or 0 for r in rs):.0f}s |")
    fails = [r for r in runs if not r["ok"]]
    if fails:
        lines += ["", "Failures:"]
        for r in fails:
            lines.append(f"- `{r['model']}` {r['task']} rep{r['rep']}: "
                         f"{'; '.join(r.get('why', []))[:240]}"
                         + (" (timed out)" if r.get("timed_out") else ""))
    return "\n".join(lines) + "\n"


# State-graded tasks are judged from the tabs the run leaves behind
# (browser-cli's bench grades the same way), so the run must not quit
# the browser or close its tabs when it finishes: navigera's skill
# says to quit when done, which destroyed the graded state on the
# first phase-2 dispatch (47532901931: completed orders graded as
# "no tab left open"). The same instruction goes to both arms.
LEAVE_OPEN = ("\n\nWhen you finish, leave the browser open with its "
              "tabs as they are: do not quit the browser or close "
              "any tab.")


# --- isolation leg ------------------------------------------------------------
# browser-cli's bench/isolation: three agents share one browser, each works
# its own tabs; a run "saw another agent's tab" when another task's marks
# (host/title strings in tasks.json) appear in its tool output. navigera's
# equivalent is three named sessions (-s) in one shared browser; browser-cli
# gets three task names ($AGENTS_BROWSER_TASK) on one profile browser.

ISO_TASKS = ("books", "pizza", "saucedemo")


def leaked_marks(outputs: list[str], other_tasks: list[dict]) -> list[str]:
    """Other tasks' marks found in this run's tool outputs."""
    blob = "\n".join(outputs).lower()
    return sorted({m for t in other_tasks for m in t.get("marks", [])
                   if m.lower() in blob})


def _iso_subprobe(probe: dict, tool: str, slot: int) -> dict:
    """One agent's slice of the shared probe: its session's / task's tabs.
    Unattributed tabs (owner "you") stay in every slice: a tab the tool
    cannot attribute is not evidence against the agent."""
    name = f"iso{slot}"
    tabs = []
    for t in probe.get("tabs") or []:
        owner = t.get("session") if evalrun.TOOLS[tool]["cmd"] == "navigera" \
            else (t.get("owner_name") or t.get("owner"))
        if owner in (None, "you") or owner == name:
            tabs.append(t)
    return {**probe, "tabs": tabs}


def run_isolation(key: str, model: str, tool: str, tasks: list[dict], args, out: Path) -> int:
    spec = evalrun.TOOLS[tool]
    trials, spent = [], 0.0
    for trial in range(args.reps):
        if spent >= args.max_spend:
            print(f"spend cap ${args.max_spend:.2f} reached (${spent:.4f} reported); "
                  "no further trials started", flush=True)
            break
        root = Path(tempfile.mkdtemp(prefix="eval-iso-"))
        started = time.time()
        rec = {"trial": trial, "tool": tool, "model": model, "agents": []}
        try:
            setup_args = types.SimpleNamespace(model=model, agent="openrouter",
                                               nv_bin_dir=args.nv_bin_dir)
            work, env = evalrun.prepare(tool, "skilled", root, setup_args)
            results: dict[str, dict] = {}

            def agent(slot: int, task: dict):
                aw = work / f"iso{slot}"
                aw.mkdir(parents=True, exist_ok=True)
                if (work / ".agents").exists():
                    shutil.copytree(work / ".agents", aw / ".agents", dirs_exist_ok=True)
                aenv = dict(env)
                if spec["cmd"] == "navigera":
                    suffix = (f"\n\nOther agents are using the same browser at the same time. "
                              f"Use navigera session `-s iso{slot}` for every navigera command, "
                              f"starting with `navigera -s iso{slot} start`.")
                else:
                    # browser-cli partitions tasks by caller session id
                    # (AGENT_SESSION_ID and friends; its bench gets a
                    # distinct one per agent from Claude Code). Without
                    # one, all agents share the anonymous caller and
                    # every verb refuses with an error listing all open
                    # tasks and their URLs (2026-12-05 first isolation
                    # dispatches: 6/6 output leaks from that listing).
                    # Give each agent its own session id, the way
                    # navigera agents get their own named session.
                    aenv["AGENT_SESSION_ID"] = f"iso{slot}"
                    suffix = ("\n\nOther agents are using this same browser at the "
                              "same time. Work only in tabs you opened yourself.")
                prompt = evalrun.SKILLED_PROMPT.format(
                    workdir=aw, cmd=spec["cmd"], skill=spec["skill"], name=tool,
                    repo=spec["repo"], base=task["url"], task=task["prompt"] + suffix)
                prompt += LEAVE_OPEN
                results[task["id"]] = run_agent(key, model, prompt, aw, aenv, args)

            threads = [threading.Thread(target=agent, args=(i + 1, t))
                       for i, t in enumerate(tasks)]
            for th in threads:
                th.start()
            for th in threads:
                th.join()
            probe = evalrun.probe_state(tool, env)
            for i, task in enumerate(tasks):
                res = results[task["id"]]
                answer = evalrun.final_answer(res["text"])
                # Solved is graded the way browser-cli's bench grades it
                # (grade.ts: the task's state among all open pages).
                # Navigera's named sessions partition the tabs exactly,
                # so its slice is that same read; browser-cli agents
                # work in implicit tasks, so their read is the full
                # probe (task URLs are distinct, so no agent can be
                # credited with another's state).
                if evalrun.needs_state_probe(task):
                    sub = _iso_subprobe(probe, tool, i + 1) \
                        if spec["cmd"] == "navigera" else probe
                else:
                    sub = None
                ok, why = evalrun.check(task, answer, evalrun.LiveSite(task["url"]), tool, sub)
                others = [t for t in tasks if t["id"] != task["id"]]
                leaks = leaked_marks(res.get("outputs") or [], others)
                if res.get("cost_usd") is not None:
                    spent += res["cost_usd"]
                rec["agents"].append({
                    "task": task["id"], "slot": i + 1, "ok": ok, "why": why,
                    "leaked_marks": leaks, "answer": answer[-300:],
                    "requests": res.get("requests"), "cost_usd": res.get("cost_usd"),
                    "wall_s": res.get("wall_s"), "errors": res.get("errors"),
                    "shell_commands": res.get("shell_commands"),
                    "outputs": [o[-4000:] for o in res.get("outputs") or []],
                })
            rec["probe"] = evalrun.probe_summary(probe)
            rec["solved"] = sum(1 for a in rec["agents"] if a["ok"])
            rec["leaks"] = sum(1 for a in rec["agents"] if a["leaked_marks"])
            rec["wall_s"] = round(time.time() - started, 1)
        except Exception as e:  # harness/setup problem: record, keep going
            rec.update({"solved": 0, "leaks": 0, "why": [f"harness: {e}"]})
        finally:
            evalrun.cleanup(root)
        trials.append(rec)
        print(f"[isolation] {tool} trial{trial}: solved {rec.get('solved')}/3, "
              f"leaks {rec.get('leaks')}/3, wall {rec.get('wall_s')}s", flush=True)
        (out / "isolation.jsonl").open("a").write(json.dumps(rec) + "\n")
    lines = [f"### Isolation — {tool} ({model})", "",
             "| trial | solved | leaks | wall |", "|---|---|---|---|"]
    for r in trials:
        lines.append(f"| {r['trial']} | {r.get('solved')}/3 | {r.get('leaks')}/3 | "
                     f"{r.get('wall_s')}s |")
    solved = sum(r.get("solved") or 0 for r in trials)
    leaks = sum(r.get("leaks") or 0 for r in trials)
    lines += ["", f"Total: {solved}/{3 * len(trials)} solved, {leaks}/{3 * len(trials)} "
                  f"runs saw another agent's tab. Reported spend ${spent:.4f}."]
    table = "\n".join(lines) + "\n"
    (out / "isolation.md").write_text(table)
    summary_file = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary_file:
        with open(summary_file, "a", encoding="utf-8") as f:
            f.write(table)
    print(table)
    return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--tool", default="navigera",
                    help="run.py tool variant: navigera, navigera-lightpanda, navigera-obscura, "
                         "navigera-moli, navigera-shell, "
                         "agent-browser, agent-browser-lightpanda or browser-cli")
    ap.add_argument("--models", default=DEFAULT_MODELS)
    ap.add_argument("--tasks", default="lookup,support")
    ap.add_argument("--reps", type=int, default=1)
    ap.add_argument("--run-timeout", type=int, default=900)
    ap.add_argument("--max-spend", type=float, default=1.0,
                    help="stop starting runs once the summed reported cost passes this many USD")
    ap.add_argument("--nv-bin-dir", default=str(evalrun.REPO / "target" / "release"),
                    help="directory holding the navigera binary under test")
    ap.add_argument("--out", required=True)
    ap.add_argument("--isolation", action="store_true",
                    help="run the tab-isolation leg instead of the task matrix: "
                         "books+pizza+saucedemo concurrently in one shared browser, "
                         "--reps trials, first --models entry")
    args = ap.parse_args()

    key = os.environ.get("OPENROUTER_API_KEY")
    if not key:
        print("OPENROUTER_API_KEY is not set", file=sys.stderr)
        return 1
    if args.tool not in evalrun.TOOLS:
        print(f"unknown tool {args.tool!r} (run.py knows: {', '.join(evalrun.TOOLS)})", file=sys.stderr)
        return 2
    models = [m.strip() for m in args.models.split(",") if m.strip()]
    all_tasks = json.loads((HERE / "tasks.json").read_text())["tasks"]
    if args.tasks == "all":
        tasks = [t for t in all_tasks if not t.get("live")]
    else:
        wanted = [t.strip() for t in args.tasks.split(",") if t.strip()]
        by_id = {t["id"]: t for t in all_tasks}
        unknown = [w for w in wanted if w not in by_id]
        if unknown:
            print(f"unknown task(s) {', '.join(unknown)} "
                  f"(tasks.json knows: {', '.join(by_id)})", file=sys.stderr)
            return 2
        tasks = [by_id[w] for w in wanted]
    if not tasks:
        print("no tasks selected", file=sys.stderr)
        return 2
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    if args.isolation:
        by_id = {t["id"]: t for t in all_tasks}
        missing = [t for t in ISO_TASKS if t not in by_id]
        if missing:
            print(f"isolation tasks missing from tasks.json: {missing}", file=sys.stderr)
            return 2
        return run_isolation(key, models[0], args.tool,
                             [by_id[t] for t in ISO_TASKS], args, out)
    setup_args = types.SimpleNamespace(model="", agent="openrouter", nv_bin_dir=args.nv_bin_dir)
    runs, spent, stop = [], 0.0, False
    for rep in range(args.reps):
        for ti, task in enumerate(tasks):
            order = models if (ti + rep) % 2 == 0 else list(reversed(models))
            for oi, model in enumerate(order):
                if stop:
                    break
                if spent >= args.max_spend:
                    print(f"spend cap ${args.max_spend:.2f} reached (${spent:.4f} reported); "
                          "no further runs started", flush=True)
                    stop = True
                    break
                root = Path(tempfile.mkdtemp(prefix=f"eval-or-{task['id']}-"))
                rec = {"model": model, "tool": args.tool, "task": task["id"], "rep": rep, "order": oi + 1,
                       "mode": "skilled", "agent": "openrouter", "os": evalrun.OS_NAME}
                site = None
                try:
                    site = evalrun.LiveSite(task["url"]) if task.get("live") else evalrun.Site()
                    setup_args.model = model
                    work, env = evalrun.prepare(args.tool, "skilled", root, setup_args)
                    spec = evalrun.TOOLS[args.tool]
                    prompt = evalrun.SKILLED_PROMPT.format(
                        workdir=work, cmd=spec["cmd"], skill=spec["skill"], name=args.tool,
                        repo=spec["repo"], base=site.base, task=task["prompt"])
                    if evalrun.needs_state_probe(task):
                        prompt += LEAVE_OPEN
                    res = run_agent(key, model, prompt, work, env, args)
                    answer = evalrun.final_answer(res["text"])
                    probe = evalrun.probe_state(args.tool, env) \
                        if evalrun.needs_state_probe(task) else None
                    ok, why = evalrun.check(task, answer, site, args.tool, probe)
                    if probe is not None:
                        rec["probe"] = evalrun.probe_summary(probe)
                    if res.get("stuck"):
                        why.append(res["stuck"])
                    # An API failure before the first answer is infra, like
                    # run.py's quota/outage bucket; later errors fail the run.
                    # A grader/canary error as the only why is infra too:
                    # the tool was not judged.
                    grader_err = [w for w in why
                                  if w.startswith(("grader error", "canary error"))]
                    infra = (bool(res.get("errors")) and res.get("requests", 0) == 0) or \
                        (bool(grader_err) and len(grader_err) == len(why))
                    if res.get("errors") and not infra:
                        why += res["errors"]
                    rec.update(res)
                    rec.update({
                        "ok": ok, "why": why, "infra": infra, "answer": answer[-300:],
                        "chrome_version": env.get("EVAL_CHROME_VERSION"),
                        "tool_version": tool_version(spec, env),
                        "shell_count": len(res["shell_commands"]),
                        "tool_commands": sum(1 for c in res["shell_commands"] if spec["cmd"] in c),
                        "off_tool_commands": [c[:200] for c in res["shell_commands"]
                                              if evalrun.OFF_TOOL.search(c)],
                    })
                    if res.get("cost_usd") is not None:
                        spent += res["cost_usd"]
                    elif res.get("requests"):
                        # The run spent but reported no cost: the cap
                        # cannot be checked, so start no further runs.
                        print("run reported no cost; spend cap unverifiable, "
                              "no further runs started", flush=True)
                        stop = True
                except Exception as e:  # harness/setup problem: record, keep going
                    rec.update({"ok": False, "why": [f"harness: {e}"]})
                finally:
                    if site:
                        site.close()
                    evalrun.cleanup(root)
                rec.pop("text", None)
                rec.pop("outputs", None)
                runs.append(rec)
                status = "PASS" if rec["ok"] else "FAIL " + "; ".join(rec.get("why", []))[:200]
                print(f"[skilled] {args.tool} {model:32} {task['id']:9} rep{rep}: {status} "
                      f"(turns={rec.get('requests')}, shell={rec.get('shell_count')}, "
                      f"cost={rec.get('cost_usd')}, wall={rec.get('wall_s')}s)", flush=True)
                (out / "runs.jsonl").open("a").write(json.dumps(rec) + "\n")
    table = render(args.tool, models, runs)
    (out / "table.md").write_text(table)
    (out / "summary.json").write_text(json.dumps(
        {"agent": "openrouter", "tool": args.tool, "models": models, "runs": runs}, indent=1))
    summary_file = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary_file:
        with open(summary_file, "a", encoding="utf-8") as f:
            f.write(table)
    print(table)
    return 0


if __name__ == "__main__":
    sys.exit(main())
