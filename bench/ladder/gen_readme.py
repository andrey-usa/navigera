#!/usr/bin/env python3
"""Write the benchmark pages from one run of the benchmark.

Usage: gen_readme.py publish.json

Numbers in the docs come from a run's publish.json, never typed by hand
(`fetch_publish.py <run id>` fetches it). Written in place:

  README.md                      its Benchmarks section, and in how many calls
                                 navigera was the fastest
  docs-site/home/index.html      the same count
  docs/benchmarks.md             the results
  docs/operations.md             how long each call takes
  docs/losses.md                 every measure another tool won
  docs/concepts/lightpanda.md    one sentence with that browser's own figures,
  docs/concepts/obscura-moli.md  never beside another browser's

Every time is a median, and a difference within 2% is a tie. The run must
be a full one: a run of only some stages can't fill the pages, and is refused.
Then build the site (docs-site/build.py --write): it checks that the pages
read well."""
import json
import math
import re
import statistics
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REPO = "https://github.com/andrey-usa/navigera"
SITE = "https://navigera.dev"
TIE = 0.02
SHELL = "chrome-headless-shell"

# publish.json's name for a tool: the pages' name, its key in `versions`, and
# what a driver runs on.
AGENTS = {
    "navigera": ("navigera", None, None),
    "agent-browser": ("agent-browser", "agent-browser", None),
    "playwright-cli": ("playwright-cli", "@playwright/cli", None),
    "Playwright MCP": ("Playwright MCP", "@playwright/mcp", None),
    "Chrome DevTools MCP": ("Chrome DevTools MCP", "chrome-devtools-mcp", None),
    "Chrome DevTools MCP --slim": ("Chrome DevTools MCP `--slim`", "chrome-devtools-mcp", None),
    "browser-use": ("browser-use", "browser-use", None),
}
DRIVERS = {
    "nv-serve": ("navigera", None, None),
    "nv-shell": ("navigera", None, None),
    "gorod": ("go-rod", "go-rod", "Go"),
    "gorod-shell": ("go-rod", "go-rod", "Go"),
    "chromedp": ("chromedp", "chromedp", "Go"),
    "chromiumoxide": ("chromiumoxide", "chromiumoxide", "Rust"),
    "chromey": ("chromey", "chromey", "Rust"),
    "puppeteer": ("Puppeteer", "puppeteer-core", "Node"),
    "playwright": ("Playwright", "playwright-core", "Node"),
    "playwright-bun": ("Playwright", "playwright-core", "Bun"),
}
FIREFOX = {
    "navigera Firefox": ("navigera", None, None),
    "navigera Firefox (Vibium build)": ("navigera", None, None),
    "Puppeteer Firefox BiDi API": ("Puppeteer", "puppeteer-core", None),
    "WebdriverIO Firefox BiDi API": ("WebdriverIO", "webdriverio", None),
    "Playwright Firefox Node API": ("Playwright", "playwright", "Node"),
    "Playwright Firefox Bun API": ("Playwright", "playwright", "Bun"),
    "Vibium Firefox API": ("Vibium", "vibium", None),
}
NAMES = {**AGENTS, **DRIVERS, **FIREFOX}

# The calls the pages show, by publish.json's name: what a reader calls it, and
# what is timed. `screenshot`, at each tool's own window size, stays in publish.json.
EVERYDAY = {
    "goto-later": ("Open a page", "Goes to the list of 500 products again, late in the session."),
    "fill": ("Fill a field", "Types a word into the search field."),
    "click": ("Click a button", "Clicks Search. A script filters the list; the page stays."),
    "click-submit": ("Submit a form", "Clicks the order form's button. A script takes the order; the page stays."),
    "read-text": ("Read one text", "Reads the page's heading."),
    "snapshot": ("Read the whole page", "The tool's own outline of the 500 products, after one line on the page changed."),
    "screenshot-720": ("Take a screenshot", "A PNG of 1280×720. This one is the average, not the median."),
    "form-batch": ("Fill in and submit a form", "Fills two fields, submits, and reads the answer."),
}
HARDER = {
    "goto": ("Open a page right after the start", "The first page a new browser opens."),
    "click-first": ("First click on a new page", "The click on Search, on a page that has just loaded."),
    "click-after-read": ("Click after reading the page", "Submits the form after the tool has read the page, as an agent does."),
    "click-other": ("Click another button after reading", "After reading the page, clicks a different button from the last one."),
    "snapshot-first": ("First read of a new page", "The outline of a page that has just loaded."),
    "snapshot-again": ("Read the page again", "A second read, with nothing done in between."),
    "click-large": ("Click on a very large page", "A button on a page of about 60,000 elements."),
    "click-large-first": ("First click on a very large page", "The same button, as the first click on that page."),
}
CALLS = {**EVERYDAY, **HARDER}
# Chrome answers a capture with its next frame, one frame or two after the
# request: the reps split between the two, so the average says more.
BY_MEAN = ("screenshot-720",)


def die(why):
    sys.exit(f"gen_readme.py: {why}")


def table(head, rows, side="---:"):
    """A markdown table: the first column holds words, the others numbers (or, with
    another `side`, a name and a number)."""
    return ["| " + " | ".join(head) + " |", "|---|" + f"{side}|" * (len(head) - 1),
            *("| " + " | ".join(r) + " |" for r in rows)]


def whole(x):
    return f"{math.floor(x + 0.5):,}"


def num(x):
    """A call's time, fine enough to show any difference that isn't a tie."""
    return f"{x:.1f}" if round(x, 1) < 100 else whole(x)


def ms(x):
    return num(x) + " ms"


def step_ms(x):
    return whole(x) + " ms"


def fine_ms(x):
    return f"{x:.2f} ms"


def sec(x):
    return f"{x:.2f} s"


def mb(x):
    return f"{x:,.0f} MB"


def kb(x):
    return f"{x / 1024:.0f} KB"


def listed(words):
    return words[0] if len(words) == 1 else ", ".join(words[:-1]) + " and " + words[-1]


class Measure:
    """One thing measured: navigera's figure and every other tool's, lower being better."""

    def __init__(self, name, mine, others, show, why=None):
        self.name, self.mine, self.show, self.why = name, mine, show, why
        self.others = [(v, who) for v, who in others if v is not None]

    @property
    def best(self):
        return min(self.others, key=lambda o: o[0])

    @property
    def lost(self):
        return bool(self.others) and self.mine is not None and self.best[0] < self.mine * (1 - TIE)

    def row(self):
        """The measure's row in a table: what won is bold, both sides of a tie."""
        v, who = self.best
        mine, best = self.show(self.mine), f"{who}, {self.show(v)}"
        return [self.name, mine if self.lost else f"**{mine}**", f"**{best}**" if v < self.mine * (1 + TIE) else best]


class Run:
    """A run's publish.json, by what the pages say about it."""

    def __init__(self, doc):
        self.doc = doc
        self.id = doc.get("run_id") or die("publish.json names no run")
        self.link = f"[run {self.id}]({REPO}/actions/runs/{self.id})"
        self.date = doc["generated_utc"][:10]
        self.versions = doc.get("versions") or {}
        self.drivers = {r["name"]: r for r in doc.get("contenders") or []}
        self.agents = {a["name"]: a for a in doc.get("agent_cli") or [] if a.get("wall_s")}
        self.memory = {p["name"]: {r["n"]: r.get("pss_mb") for r in p["runs"]} for p in doc.get("parallel") or []}
        self.ops = {o["name"]: o for o in doc.get("ops") or []}
        for what, held in (("session", "nv-serve" in self.drivers), ("agent", "navigera" in self.agents),
                           ("parallel", "navigera" in self.memory), ("ops", "navigera" in self.ops)):
            if not held:
                die(f"run {self.id} has no `{what}` stage for navigera: the pages need a full run")

    def name(self, key, version=True):
        """A tool as the pages name it: `go-rod 0.116.2 (Go)`."""
        words, version_key, on = NAMES[key]
        number = self.versions.get(version_key or "", "").lstrip("v")
        if version and number:
            head, tick, option = words.partition(" `")
            words = f"{head} {number}{tick}{option}"
        # In few words, only a tool measured on two of them says what it runs on.
        return words + (f" ({on})" if on and (version or words == "Playwright") else "")

    def major(self, key):
        found = re.search(r"(\d+)\.", self.versions.get(key, ""))
        return found.group(1) if found else ""


def middle(stage):
    return (stage or {}).get("median_wall_s")


def middle_eval(row):
    runs = (row.get("eval") or {}).get("runs_mean_ms")
    return statistics.median(runs) if runs else None


def driver_measures(run, mine, others, on=""):
    """navigera against the libraries, on one browser."""
    get = {
        f"A session from your own program{on}": (lambda r: middle(r["session"]), sec, None),
        f"A cold start from your own program{on}": (lambda r: middle(r.get("cold")), sec, None),
        f"One eval from your own program{on}": (middle_eval, fine_ms, "eval"),
        f"The driver's own memory{on}": (lambda r: r["session"]["driver_rss_mb"], mb, None),
        f"The browser's memory in that session{on}": (lambda r: r["session"]["browser_pss_mb"] or None, mb, None),
        f"Opening example.com, a live site{on}": (lambda r: middle(r.get("realworld")), sec, None),
        f"Browsing GitHub, a live site{on}": (lambda r: middle(r.get("browse")), sec, "browse"),
    }
    return [Measure(name, f(run.drivers[mine]), [(f(run.drivers[o]), run.name(o, False)) for o in others], show, why)
            for name, (f, show, why) in get.items()]


def agent_measures(run):
    """navigera against the other tools an agent can use."""
    others = [a for a in run.agents if a in AGENTS and a != "navigera"]

    def measure(name, key, show, among=others):
        return Measure(name, run.agents["navigera"][key], [(run.agents[a].get(key), run.name(a, False)) for a in among], show)
    most = max(run.memory["navigera"])
    return [
        measure("First page open, for an agent", "first_page_ms", lambda v: sec(v / 1000)),
        measure("Each step after that", "step_ms", step_ms),
        measure("The whole session, for an agent", "wall_s", sec),
        # `--slim` shows the page's text alone: no outline to compare.
        measure("The outline of a page with 500 products", "snapshot_bytes", kb, [a for a in others if "--slim" not in a]),
        Measure(f"Memory with {count(most)} agents", run.memory["navigera"][most],
                [(run.memory[a].get(most), run.name(a, False)) for a in run.memory if a in AGENTS and a != "navigera"],
                mb, "memory"),
    ]


def count(n):
    return ("zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten")[n] if n <= 10 else str(n)


# ------------------------------------------------------------------ calls


def call_ms(op, cell):
    """A call's time where it can be ranked: every rep done, by the median (or the mean, BY_MEAN)."""
    if cell.get("incomplete"):
        return None
    return cell.get("mean_ms" if op in BY_MEAN else "median_ms")


def cell_text(op, cell):
    if cell.get("not_run") or not cell:
        return "—"
    if cell.get("incomplete"):
        return f"{cell.get('reps', 0)} of {cell.get('expected_reps', 10)} worked"
    took = call_ms(op, cell)
    return "failed" if took is None else num(took)


def build_of(arm):
    info = arm.get("browser_info") or []
    info = info[0] if isinstance(info, list) and info else info
    return (info or {}).get("browser_build")


def chrome_arms(run):
    return [run.ops[a] for a in AGENTS if a in run.ops]


def firefox_groups(run):
    """Firefox tools with the navigera arm on the same build of Firefox where the
    run has one (Vibium brings its own), else with navigera on the plain one."""
    mine = [a for a in run.ops.values() if a["name"] in FIREFOX and a["name"].startswith("navigera")]
    groups = [(m, []) for m in mine]
    for key in FIREFOX:
        arm = run.ops.get(key)
        if arm is None or arm in mine or not mine:
            continue
        same = next((g for g in groups if build_of(g[0]) and build_of(g[0]) == build_of(arm)), groups[0])
        same[1].append(arm)
    return [(m, others) for m, others in groups if others]


def call_table(run, arms, calls):
    rows = []
    for op, (name, _) in calls.items():
        cells = [(arm.get("cells") or {}).get(op) or {} for arm in arms]
        if not any(cells):
            continue
        took = [call_ms(op, c) for c in cells]
        first = min((t for t in took if t is not None), default=None)
        rows.append([name] + [f"**{cell_text(op, c)}**" if t is not None and t <= first * (1 + TIE) else cell_text(op, c)
                              for c, t in zip(cells, took)])
    return table(["Call, in ms"] + [run.name(arm["name"], False) for arm in arms], rows)


def call_measures(run, mine, others):
    """navigera's calls against the tools that do the same in as many calls."""
    out = []
    for op, (name, _) in CALLS.items():
        cell = (mine.get("cells") or {}).get(op) or {}
        same = [(call_ms(op, (o.get("cells") or {}).get(op) or {}), run.name(o["name"], False)) for o in others
                if ((o.get("cells") or {}).get(op) or {}).get("calls") == cell.get("calls")]
        if call_ms(op, cell) is not None and any(v is not None for v, _ in same):
            out.append(Measure(name, call_ms(op, cell), same, ms, op))
    return out


# ------------------------------------------------------------------ pages


def results_page(run):
    agent = agent_measures(run)
    on_chrome = [d for d in DRIVERS if d in run.drivers and not d.endswith("-shell")]
    chrome = driver_measures(run, "nv-serve", [d for d in on_chrome if d != "nv-serve"])
    short = [agent[0], agent[1], agent[4], chrome[0], chrome[2]]
    out = [
        "# Benchmark results", "",
        "Here navigera and other tools do the same work, on the same machine and in the same browser. "
        f"Every number comes from one public CI run: {run.link}, {run.date}.", "",
        *table(["Measure", "navigera", "Best of the others"], [m.row() for m in short], "---"), "",
        "Three more pages go further:", "",
        "- [Time per call](operations.md): a click, a fill and a read, in every tool.",
        "- [Where other tools do better](losses.md): every measure navigera didn't win.",
        "- [Real tasks with an AI model](agent-eval.md): the turns and tokens a model needs.", "",
        "## For AI agents", "",
        "Each tool takes the same steps, one command or one MCP call at a time, as an agent would. It opens a list of "
        "500 products, reads it, filters it, takes a screenshot, and opens a second page.", "",
        "<!-- bars -->",
        *table(["Tool", "First page open", "Each step after", "Whole session", "Page as text"],
               [[run.name(a), sec(run.agents[a]["first_page_ms"] / 1000), step_ms(run.agents[a]["step_ms"]),
                 sec(run.agents[a]["wall_s"]), kb(run.agents[a]["snapshot_bytes"])] for a in by_first_page(run)]), "",
        "The first column counts from nothing running, so the browser's start is in it. The last is the text an agent gets "
        "for the page of 500 products.", "",
    ]
    batch = run.agents.get("navigera (batch)")
    if batch:
        out += [f"With [`batch`](reference/commands-sessions.md#batch), navigera takes the same steps in {batch['calls']} calls instead "
                f"of {run.agents['navigera']['calls']}, in {sec(batch['wall_s'])}.", ""]
    notes = {
        "playwright-cli": "playwright-cli and Playwright MCP wait half a second after a click or an eval.",
        "Chrome DevTools MCP --slim": "Chrome DevTools MCP's `--slim` mode clicks and fills by script, without a real mouse "
                                      "or keyboard. It shows the agent the page's text, with nothing to click.",
        "browser-use": "browser-use connects to a Chrome that is already open. The benchmark starts one for it, and that "
                       "start is in its first page.",
    }
    out += ["Some of these figures come from how a tool works:", "",
            *(f"- {text}" for key, text in notes.items() if key in run.agents), ""]
    out += memory_part(run)
    out += [
        "## From your own program", "",
        "The same steps without an agent: a program drives Chrome through a library, or through "
        "[`navigera serve`](guides/programs.md).", "",
        "<!-- bars -->",
        *driver_table(run, on_chrome), "",
        "A cold start opens the browser, asks the page one thing, and closes the browser again. One eval asks the page for "
        "its title, 200 times in a row.", "",
    ]
    if {"nv-shell", "gorod-shell"} <= set(run.drivers):
        ours, theirs = run.drivers["nv-shell"], run.drivers["gorod-shell"]
        out += [f"On {SHELL}, Chrome's smaller build for servers, the session takes {sec(middle(ours['session']))} with "
                f"navigera and {sec(middle(theirs['session']))} with go-rod. A cold start takes {sec(middle(ours['cold']))} "
                f"and {sec(middle(theirs['cold']))}.", ""]
    live = [d for d in on_chrome if middle(run.drivers[d].get("realworld")) and middle(run.drivers[d].get("browse"))]
    if "nv-serve" in live:
        live.sort(key=lambda d: middle(run.drivers[d]["realworld"]))
        out += [
            "## On live sites", "",
            "Two public sites, so the network is part of these times. GitHub's pages also change from one run to the next.", "",
            "<!-- bars -->",
            *table(["Driver", "Open example.com", "Browse GitHub"],
                   [[run.name(d), sec(middle(run.drivers[d]["realworld"])), sec(middle(run.drivers[d]["browse"]))] for d in live]), "",
            "On GitHub, navigera's click waits until the new page has loaded. The others return at once and check the "
            "address until it changes, so they don't time exactly the same thing.", "",
        ]
    return out + how_part(run)


def by_first_page(run):
    return sorted((a for a in AGENTS if a in run.agents), key=lambda a: run.agents[a]["first_page_ms"])


def memory_part(run):
    sizes = sorted(run.memory["navigera"])
    names = {"navigera (own browser)": "navigera `--own-browser`"}
    order = ["navigera", "navigera (own browser)"] + [a for a in AGENTS if a != "navigera"]
    rows = []
    held_last = {a: run.memory[a].get(sizes[-1]) or math.inf for a in order if a in run.memory}
    for a in sorted(held_last, key=held_last.get):
        held = [run.memory[a].get(n) for n in sizes]
        each = mb((held[-1] - held[0]) / (sizes[-1] - sizes[0])) if held[0] and held[-1] else "—"
        rows.append([names.get(a) or run.name(a)] + [mb(v) if v else "failed" for v in held] + [each])
    warm = next((s["ms"] for s in run.agents["navigera"].get("steps") or [] if s["op"] == "start warm"), None)
    return [
        "## Several agents at once", "",
        "Memory with several agents at work, each in its own session. It counts everything a tool starts: "
        "browsers, servers and helpers.", "",
        "<!-- bars -->",
        *table(["Tool"] + [f"{n} agent{'s' if n > 1 else ''}" for n in sizes] + ["Each one more"], rows), "",
        "navigera's sessions share one browser, and each keeps its own cookies."
        + (f" The second session starts in {step_ms(warm)}, because the browser is already running." if warm else "")
        + (" browser-use's agents share one browser and one set of cookies." if "browser-use" in run.memory else "")
        + " The other tools start a browser for every agent.", "",
    ]


def driver_table(run, names):
    names = sorted(names, key=lambda d: middle(run.drivers[d]["session"]))
    return table(["Driver", "Session", "Cold start", "One eval", "Its own memory", "Chrome's memory"],
                 [[run.name(d), sec(middle(r["session"])), sec(middle(r["cold"])) if r.get("cold") else "—",
                   fine_ms(middle_eval(r)) if r.get("eval") else "—", mb(r["session"]["driver_rss_mb"]),
                   mb(r["session"]["browser_pss_mb"]) if r["session"]["browser_pss_mb"] else "—"]
                  for d, r in ((d, run.drivers[d]) for d in names)])


def reps(stages, fallback):
    return max((len((s or {}).get("runs_wall_s") or []) for s in stages), default=0) or fallback


def how_part(run):
    doc, serve = run.doc, run.drivers["nv-serve"]
    machine = re.search(r"Env: (.*?) — (\d+) vCPU", doc.get("env") or "")
    cpu = re.sub(r"\s+\d+-Core Processor", "", machine.group(1)) if machine else ""
    failed = doc.get("build_failed") or {}
    out = [
        "## How it's measured", "",
        "The test pages are on the same machine, so the network plays no part. They never change: a list of 500 products, and "
        "a page with a table of 1,000 rows.", "",
        "Every tool must bring back exactly the same data, or the run fails. The tools take turns, so a slow moment "
        "on the machine doesn't hit only one of them.", "",
        f"Each time is a median: of {doc['reps']} sessions, {reps([serve.get('cold')], 15)} cold starts, "
        f"{doc.get('agent_reps', 9)} agent sessions, and {reps([serve.get('realworld')], 9)} visits to a live site. Memory "
        "counts what several processes share once.", "",
        "navigera is the Linux build you download. The agent tools are at their newest releases, with one exception: "
        "agent-browser 0.45.1 waits longer after every click and fill, so the faster 0.45.0 is measured.", "",
        f"The machine is one of GitHub's (`{(doc.get('runner') or 'ubuntu-latest').split(',')[0]}`"
        + (f", {cpu} with {machine.group(2)} cores" if machine else "") + f"), with Chrome {run.major('chrome')}. Machines "
        "differ from run to run, so compare numbers within one run only.", "",
    ]
    if failed:
        out += ["Not measured in this run, because the build failed: " + listed([DRIVERS[d][0] for d in failed if d in DRIVERS]) + ".", ""]
    out += [
        "## Run it yourself", "",
        f"The benchmark runs every Monday on GitHub ([its workflow]({REPO}/blob/master/.github/workflows/bench.yml)). To run "
        f"it on your own Linux machine, follow [its guide]({REPO}/blob/master/bench/ladder/README.md#run-it).", "",
        "It also times navigera in other browsers. Each browser is built for its own kind of work, so these pages compare "
        "tools, and never one browser with another.", "",
    ]
    return out


def calls_page(run):
    arms = chrome_arms(run)
    out = [
        "# Time per call", "",
        "This page shows how long one call takes once the browser is open: a click, a fill, a look at the page. Every tool "
        "makes the same call on the same page.", "",
        f"All times are in milliseconds, the median of 10 calls, from {run.link} of {run.date}. In each row the fastest is "
        "bold, and so is any other within 2% of it.", "",
        "## On Chrome", "",
        *call_table(run, arms, EVERYDAY), "",
        *one_call_note(run, arms),
        "The same calls at harder moments, such as the first one on a new page:", "",
        *call_table(run, arms, HARDER), "",
    ]
    sizes = {run.name(a["name"], False): a["cells"]["screenshot-720"].get("png_bytes_median") for a in arms
             if (a.get("cells") or {}).get("screenshot-720")}
    small, large = [n for n, b in sizes.items() if b and b < 40960], [n for n, b in sizes.items() if b and b >= 40960]
    if "navigera" in large and small:
        out += [f"{listed(large)} use{'s' if len(large) == 1 else ''} Chrome's faster way to write a PNG, and the file is "
                f"larger for it: {kb(sizes['navigera'])} here, against {kb(min(sizes[n] for n in small))} from "
                f"{listed(small)}.", ""]
    for mine, others in firefox_groups(run):
        group = [mine] + others
        number = re.search(r"(\d+)\.", str((mine.get("browser_info") or [{}])[0].get("binary_version") or ""))
        number = f" {number.group(1)}" if number else ""
        if "Vibium" in mine["name"]:
            out += [f"## On Vibium's Firefox{number}", "",
                    "Vibium brings a Firefox of its own, so navigera is timed on that one too.", ""]
        else:
            out += [f"## On Firefox{number}", "",
                    "The other tools here are libraries: one program stays open and makes every call. navigera starts a new "
                    "process for each command, as it does on Chrome.", ""]
        out += [*call_table(run, group, CALLS), "", *missing_note(run, group)]
        if any(a["name"].startswith("Playwright") for a in others):
            out += ["Playwright uses its own patched build of Firefox.", ""]
    out += [
        "## What each call does", "",
        "| Call | What is timed |", "|---|---|", *(f"| {name} | {what} |" for name, what in CALLS.values()), "",
        "## How it's timed", "",
        "A command-line tool starts a new process for each call, and that start is in its time. An MCP server keeps "
        "running and answers over a pipe.", "",
        "The calls come in two rounds of five, with the tools in reverse order in the second. Afterwards the page is "
        "checked, outside the timed part: a call only counts if it did its work.", "",
        "Chrome sends a screenshot with its next frame, so the time depends on when the request arrives. The pauses between "
        "calls vary for that reason, in the same way for every tool.", "",
        "Each tool prints its own kind of outline, so the rows about reading compare time, not the amount of text. The "
        "versions are on the [results](benchmarks.md) page.", "",
    ]
    return out


def one_call_note(run, arms):
    calls = {run.name(a["name"], False): ((a.get("cells") or {}).get("form-batch") or {}).get("calls") for a in arms}
    one, more = [n for n, c in calls.items() if c == 1], [n for n, c in calls.items() if c and c > 1]
    if not one or not more:
        return []
    return [f"The form at the end is one call with {listed(one)}. It takes {listed(more)} four.", ""]


def missing_note(run, arms):
    """Which tools have no way to read a page, where a cell is a dash for it."""
    none = [run.name(a["name"], False) for a in arms if ((a.get("cells") or {}).get("snapshot") or {}).get("not_run")]
    return [f"{listed(none)} can't read a page as an outline, so those rows have a dash.", ""] if none else []


def losses_page(run):
    on_chrome = [d for d in DRIVERS if d in run.drivers and not d.endswith("-shell")]
    chrome = [*driver_measures(run, "nv-serve", [d for d in on_chrome if d != "nv-serve"])]
    if {"nv-shell", "gorod-shell"} <= set(run.drivers):
        chrome += driver_measures(run, "nv-shell", ["gorod-shell"], f", on {SHELL}")
    chrome += agent_measures(run)
    arms = chrome_arms(run)
    chrome += call_measures(run, arms[0], arms[1:])
    lost = [m for m in chrome if m.lost]
    out = [
        "# Where other tools do better", "",
        f"navigera doesn't win everywhere. This is every measure in {run.link} of {run.date} where another tool was more than "
        "2% better. A smaller difference is a tie.", "",
        "## On Chrome", "",
        *(lost_table(lost) if lost else ["None in this run."]), "",
    ]
    out += reasons(chrome_reasons(run, lost))
    lost_firefox = []
    for mine, others in firefox_groups(run):
        lost = [m for m in call_measures(run, mine, others) if m.lost]
        lost_firefox += lost
        out += ["## On Vibium's Firefox" if "Vibium" in mine["name"] else "## On Firefox", "",
                *(lost_table(lost) if lost else ["None in this run."]), ""]
    out += reasons(firefox_reasons(lost_firefox))
    out += [
        "## With an AI model", "",
        "A model's turns and tokens are measured apart, with the cases where navigera came second: "
        "[Real tasks with an AI model](agent-eval.md).", "",
    ]
    return out


def lost_table(lost):
    return table(["Measure", "Best", "navigera"],
                 [[m.name, f"{m.best[1]}, {m.show(m.best[0])}", m.show(m.mine)] for m in lost], "---")


def reasons(why):
    return ["### Why", "", *(line for text in why for line in (text, ""))] if why else []


def chrome_reasons(run, lost):
    keys, out = {m.why for m in lost}, []
    if "eval" in keys:
        out.append("go-rod is a library inside your program. navigera is a program of its own, so each answer crosses from one "
                   "process to another.")
    if "browse" in keys:
        out.append("On GitHub, navigera's click waits until the new page has loaded. The others return at once and check the "
                   "address until it changes.")
    if "memory" in keys:
        out.append("browser-use's agents share one browser and one set of cookies. navigera's sessions share a browser too, but "
                   "each keeps cookies of its own.")
    if keys & {"click-after-read", "click-other"}:
        cells = run.ops["navigera"]["cells"]
        out.append("Once an agent has read a page, navigera's answer to a click says what the click changed there, so the agent "
                   "needn't read the page again. That takes time: the form's button takes "
                   f"{ms(cells['click-after-read']['median_ms'])} after a read, and {ms(cells['click-submit']['median_ms'])} "
                   "without one.")
    return out


def firefox_reasons(lost):
    """Studied apart from the benchmark, so each reason names its own runs."""
    keys, out = {m.why for m in lost}, []

    def of(number):
        return f"[run {number}]({REPO}/actions/runs/{number})"
    if keys:
        out.append("The other tools here are libraries that stay open. navigera starts a new process for each command.")
    if "goto" in keys:
        out.append("After opening a page, navigera also reads its address, title and status. Firefox answers slowly in its first "
                   f"seconds: that read takes 8.6 ms on the first pages and 1.5 ms later ({of(50551609620)}).")
    if any(str(k).startswith("snapshot") for k in keys):
        out.append("navigera reads more of the page than Vibium does: texts, styles, positions and every attribute, to know what is "
                   f"hidden and what can be clicked. On the same Firefox that took 19.1 ms against 13.3 ({of(50119714535)}).")
    return out


def readme_part(run):
    arms = chrome_arms(run)
    agent = agent_measures(run)
    drivers = driver_measures(run, "nv-serve", [d for d in DRIVERS if d in run.drivers and d != "nv-serve" and not d.endswith("-shell")])
    shell = driver_measures(run, "nv-shell", ["gorod-shell"], f", on {SHELL}") if {"nv-shell", "gorod-shell"} <= set(run.drivers) else []
    lost = sum(m.lost for m in agent + drivers + shell + call_measures(run, arms[0], arms[1:]))
    lost_firefox = sum(m.lost for mine, others in firefox_groups(run) for m in call_measures(run, mine, others))
    most = max(run.memory["navigera"])
    session = drivers[0]
    where = " and ".join(w for n, w in ((lost, f"{lost} measures on Chrome"), (lost_firefox, f"{lost_firefox} on Firefox")) if n)
    return [
        "## Benchmarks", "",
        f"The same steps in every tool, one call at a time, as an agent takes them ({run.link}, {run.date}):", "",
        *table(["Tool", "First page open", "Each step after", f"Memory with {count(most)} agents"],
               [[run.name(a), sec(run.agents[a]["first_page_ms"] / 1000), step_ms(run.agents[a]["step_ms"]),
                 mb(run.memory[a][most]) if (run.memory.get(a) or {}).get(most) else "—"] for a in by_first_page(run)]), "",
        f"From your own program, a whole session takes {sec(session.mine)} with navigera and {sec(session.best[0])} with "
        f"{session.best[1]}, the fastest library here.", "",
        (f"Other tools did better on {where}. [Which ones, and why]({SITE}/benchmarks/losses.html)" if where else
         f"No other tool did better in this run ([how that is judged]({SITE}/benchmarks/losses.html))")
        + f" · [All results, and how they are measured]({SITE}/benchmarks/results.html)", "",
    ]


# ------------------------------------------------------------------ files


def put_section(text, section, heading="## Benchmarks"):
    at = text.index(heading + "\n")
    end = text.find("\n## ", at + 1)
    return text[:at] + "\n".join(section) + (text[end:] if end >= 0 else "")


def own_figures(run, text, file, contender, name, how):
    """The page with this browser's one sentence of numbers from this run."""
    row = run.drivers.get(contender)
    if not row or not row["session"].get("browser_pss_mb"):
        return text  # not in this run: the sentence keeps the run it names
    said = (f"In the benchmark session{how} {name} used {mb(row['session']['browser_pss_mb'])} of memory and navigera finished "
            f"in {sec(middle(row['session']))} ({run.link}).")
    text, n = re.subn(r"In the benchmark session.*?\)\)\.", lambda _: said, text, count=1)
    return text if n else die(f"{file} has no sentence that opens \"In the benchmark session\"")


def fastest_calls(run, text, file):
    """The page with the count of Chrome calls navigera won outright, a tie not counted."""
    arms = chrome_arms(run)
    rows = [row for calls in (EVERYDAY, HARDER) for row in call_table(run, arms, calls)[2:]]
    won = sum([("**" in cell) for cell in row.split("|")[2:-1]] == [True] + [False] * (len(arms) - 1) for row in rows)
    text, n = re.subn(r"Fastest of \w+ tools in (\[|<a [^>]*>)\d+ of \d+ timed calls",
                      lambda m: f"Fastest of {count(len(arms))} tools in {m[1]}{won} of {len(rows)} timed calls", text)
    return text if n == 1 else die(f"{file} has {n} sentences like \"Fastest of six tools in 13 of 16 timed calls\", not one")


def write(run, root):
    pages = {"docs/benchmarks.md": results_page(run), "docs/operations.md": calls_page(run), "docs/losses.md": losses_page(run)}
    files = {name: "\n".join(lines) for name, lines in pages.items()}
    readme = put_section((root / "README.md").read_text(encoding="utf-8"), readme_part(run))
    files["README.md"] = fastest_calls(run, readme, "README.md")
    home = "docs-site/home/index.html"
    files[home] = fastest_calls(run, (root / home).read_text(encoding="utf-8"), home)
    for file, contender, name, how in (("docs/concepts/lightpanda.md", "nv-lightpanda", "Lightpanda", ", with one tab,"),
                                       ("docs/concepts/obscura-moli.md", "nv-moli", "Moli", "")):
        files[file] = own_figures(run, (root / file).read_text(encoding="utf-8"), file, contender, name, how)
    for name, text in files.items():
        (root / name).write_text(text, encoding="utf-8")
    return list(files)


if __name__ == "__main__":
    if len(sys.argv) != 2 or sys.argv[1].startswith("-"):
        sys.exit(__doc__)
    this = Run(json.loads(Path(sys.argv[1]).read_text(encoding="utf-8")))
    print(f"Written from run {this.id}: " + ", ".join(write(this, ROOT)))
