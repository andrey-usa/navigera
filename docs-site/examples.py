#!/usr/bin/env python3
"""Run the commands the docs show, and compare what they print.

  python3 docs-site/examples.py --binary target/release/navigera [PAGE...]
  python3 docs-site/examples.py --binary target/release/navigera --write [PAGE...]
  python3 docs-site/examples.py --binary target/release/navigera --reference [docs]

A page under docs/ takes part when it has a `<!-- run -->` line. Every `$ ` line
of its ```console blocks is then run, in order, in one shell, against the demo
shop (bench/site/server.py), which the docs write as localhost:3000, and what it
prints must be what the page shows under it. Each page has a shop and a browser
of its own, so several run at once (--jobs). Numbers may differ (a size, a
time), and so may refs: the page's own are followed from the output they are in
to the commands that use them. A `note:` line may come with a later command than
on the page. `…` in an output stands for any text, and a line of its own for any
lines. --write puts what a command prints where the page has a `?` line (`? 12`:
its first 12 lines). A session on Lightpanda, Moli or Obscura is left out where
that browser isn't installed.

In a page, on lines of their own:

  <!-- run: COMMAND -->    run here, and not shown to the reader
  <!-- not run -->         the next block is only shown: it needs a person, a
                           phone, another system or a signed-in browser

--reference checks the pages under docs/reference/ against the binary: every
command `navigera --help` lists has a heading there, and every option that
`navigera help <command>` names is in its section, or on the pages about
naming an element and the options every command has. And every message on the
errors page is one that navigera's source, or Chrome, still prints. With `docs`
after it, the examples are run as well: what CI does.

The start page's folder, docs-site/home/, is served too, as https://navigera.dev.
Python 3.9+, standard library only."""
import argparse
import concurrent.futures
import difflib
import os
import pathlib
import queue
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
DOCS = ROOT / "docs"
SHOP, SITE = "localhost:3000", "https://navigera.dev"  # as the docs write them
MARK = "--examples-done--"
HEREDOC = re.compile(r"<<-?\s*['\"]?(\w+)['\"]?")
REF = re.compile(r"\bref=(\d+)")
SKIP = "…"  # any text
START = re.compile(r"^navigera\b.* start\b(?:.*--engine[ =](lightpanda|moli|obscura)\b)?")


def here(engine):
    """Whether this browser is installed: named by its variable, or on PATH."""
    return bool(os.environ.get(f"{engine.upper()}_BIN") or shutil.which(engine))


def answers(url):
    try:
        with urllib.request.urlopen(url, timeout=1):
            return True
    except OSError:
        return False


class Server:
    """A local web server for as long as a page's examples run."""

    def __init__(self, args, path):
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            self.port = s.getsockname()[1]
        self.host = f"localhost:{self.port}"
        self.proc = subprocess.Popen([a.replace("PORT", str(self.port)) for a in args],
                                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for _ in range(200):
            if answers(f"http://{self.host}{path}"):
                return
            time.sleep(0.05)
        self.stop()
        raise RuntimeError(f"{args[1]} didn't start")

    def stop(self):
        self.proc.kill()
        self.proc.wait()


class Shell:
    """One bash for a page: variables and the working directory carry over."""

    def __init__(self, env, cwd):
        self.dir = pathlib.Path(tempfile.mkdtemp(prefix="examples-sh-"))
        self.proc = subprocess.Popen(["bash", "--noprofile", "--norc"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.STDOUT, env=env, cwd=cwd, text=True, encoding="utf-8")
        self.lines = queue.Queue()
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.proc.stdout:
            self.lines.put(line)

    def run(self, command, timeout=90):
        file = self.dir / "command"
        file.write_text(command + "\n", encoding="utf-8")
        self.proc.stdin.write(f". {file} </dev/null 2>&1; printf '\\n%s\\n' {MARK}\n")
        self.proc.stdin.flush()
        out, end = [], time.time() + timeout
        while True:
            try:
                line = self.lines.get(timeout=max(0.1, end - time.time()))
            except queue.Empty:
                return "".join(out) + f"(no end after {timeout} s)", False
            if line.strip() == MARK:
                return re.sub(r"\n\Z", "", "".join(out)).rstrip("\n"), True
            out.append(line)

    def stop(self):
        self.proc.kill()
        shutil.rmtree(self.dir, ignore_errors=True)


def parse(text):
    """A page as a list of (kind, ...): the lines as they are, and between them what runs."""
    out, lines, i, skip = [], text.split("\n"), 0, False
    while i < len(lines):
        line = lines[i]
        hidden = re.fullmatch(r"\s*<!-- run: (.*) -->\s*", line)
        if hidden:
            out += [("line", line), ("hidden", hidden.group(1))]
        elif re.fullmatch(r"\s*<!-- not run -->\s*", line):
            out.append(("line", line))
            skip = True
        elif re.fullmatch(r"\s*```console\s*", line) and not skip:
            out.append(("line", line))
            i += 1
            while not lines[i].strip().startswith("```"):
                if lines[i].startswith("$ "):
                    command = [lines[i][2:]]
                    end = HEREDOC.search(command[0])
                    while end or command[-1].endswith("\\"):
                        i += 1
                        command.append(lines[i])
                        if end and lines[i].strip() == end.group(1):
                            break
                    i += 1
                    shown = []
                    while not lines[i].startswith("$ ") and not lines[i].strip().startswith("```"):
                        shown.append(lines[i])
                        i += 1
                    out.append(("command", "\n".join(command), shown))
                else:
                    out.append(("line", lines[i]))
                    i += 1
            out.append(("line", lines[i]))
        else:
            if line.strip().startswith("```"):
                skip = False
                fence = line.strip()[:3]
                out.append(("line", line))
                i += 1
                while i < len(lines) and not lines[i].strip().startswith(fence):
                    out.append(("line", lines[i]))
                    i += 1
            out.append(("line", lines[i]))
        i += 1
    return out


def pattern(shown):
    """What the page shows, as a pattern: numbers are any numbers, `…` any text."""
    out = []
    for line in shown:
        if line.strip() == SKIP:
            out.append(r"(?:.*(?:\n|\Z))*?")
            continue
        parts = [re.sub(r"\d+(?:\\\.\d+)?", lambda _: r"\d+(?:\.\d+)?", re.escape(p).replace(r"\ ", " "))
                 for p in line.rstrip().split(SKIP)]
        out.append(".*".join(parts) + r"[ \t]*(?:\n|\Z)")
    return re.compile("".join(out))


def without_comment(command):
    return re.sub(r"\s+#\s.*$", "", command) if "\n" not in command else command


def run_page(page, binary, write):
    text = page.read_text(encoding="utf-8")
    if "<!-- run -->" not in text:
        return None
    tmp = pathlib.Path(tempfile.mkdtemp(prefix="examples-"))
    (tmp / "bin").mkdir()
    (tmp / "bin" / "navigera").symlink_to(binary)
    (tmp / "work").mkdir()
    (tmp / "run").mkdir(mode=0o700)
    env = {k: v for k, v in os.environ.items() if not k.startswith("NAVIGERA")}
    env.update(PATH=f"{tmp / 'bin'}:{env['PATH']}", XDG_RUNTIME_DIR=str(tmp / "run"), HOME=str(tmp), PS1="",
               NAVIGERA_SHARED_GRACE_S="1")
    shop = Server([sys.executable, str(ROOT / "bench/site/server.py"), "--port", "PORT"], "/shop")
    site = Server([sys.executable, "-m", "http.server", "PORT", "--bind", "127.0.0.1", "--directory",
                   str(ROOT / "docs-site/home")], "/")
    shell = Shell(env, tmp / "work")

    def there(command):
        return command.replace(SITE, f"http://{site.host}").replace(SHOP, shop.host)

    def back(printed):
        for a, b in ((f"http://{site.host}", SITE), (shop.host, SHOP), (str(tmp / "work"), "/home/you/project"),
                     (str(tmp), "/home/you")):
            printed = printed.replace(a, b)
        return printed

    out, problems, refs, count, missing, without, owed = [], [], {}, 0, None, [], []
    try:
        for piece in parse(text):
            if piece[0] == "line":
                out.append(piece[1])
                continue
            command = piece[1]
            start = START.match(command)
            if start:
                missing = start.group(1) if start.group(1) and not here(start.group(1)) else None
                without += [missing] if missing else []
            if missing:  # until the next session starts
                if piece[0] != "hidden":
                    out += ("$ " + command).split("\n") + piece[2]
                continue
            ran = re.sub(r"(?<![\w.=/:-])(\d+)(?![\w.:/-])", lambda m: refs.get(m.group(1), m.group(1)), command)
            printed, ended = shell.run(there(ran))
            printed = back(printed)
            if piece[0] == "hidden":
                if not ended:
                    problems.append(f"{command}: {printed}")
                continue
            count += 1
            shown = piece[2]
            got = printed.split("\n") if printed else []
            out += ("$ " + command).split("\n")
            ask = re.fullmatch(r"\?(?: (\d+))?", "\n".join(shown).strip())
            if ask:
                keep = int(ask.group(1) or len(got))
                out += (got[:keep] + [SKIP] * (len(got) > keep)) if write else shown
                if not write:
                    problems.append(f"$ {command}\n      has no output yet: --write puts it in")
                continue
            out += shown
            # A note tells what the page did meanwhile: on a slow machine it comes with a later command.
            for note in owed[:]:
                line = next((g for g in got if pattern([note]).fullmatch(g)), None)
                if line is not None:
                    got.remove(line)
                    owed.remove(note)
            notes = [line for line in shown if line.startswith("note: ")]
            rest = [line for line in shown if line not in notes]
            if notes and pattern(rest).fullmatch("\n".join(got)):
                owed += notes
            elif not pattern(shown).fullmatch("\n".join(got)):
                diff = difflib.unified_diff(shown, got, "the page", "printed", lineterm="", n=1)
                problems.append(f"$ {command}\n" + "\n".join("      " + d for d in list(diff)[:40]))
                continue
            # The page's refs, by the line they are on, to the ones this run gave.
            left = got[:]
            for line in shown:
                mine = REF.findall(line)
                if not mine or SKIP in line:
                    continue
                bare = re.sub(r"\d+", "0", line.strip())
                for j, other in enumerate(left):
                    if re.sub(r"\d+", "0", other.strip()) == bare:
                        refs.update(zip(mine, REF.findall(other)))
                        left[j] = ""
                        break
    finally:
        shell.run("navigera sessions --clean --all", 30)
        shell.stop()
        shop.stop()
        site.stop()
        time.sleep(0.1)
        shutil.rmtree(tmp, ignore_errors=True)
    problems += [f"{note}\n      this never came" for note in owed]
    if write and "\n".join(out) != text:
        page.write_text("\n".join(out), encoding="utf-8")
    return count, problems, without


def reference(binary):
    """The reference pages against the binary's own help."""
    def ask(*args):
        return subprocess.run([binary, *args], capture_output=True, text=True, check=True).stdout

    text = ask("--help")
    first = text.split("FIRST COMMANDS:")[1].split("OTHER COMMANDS:")[0]
    commands = re.findall(r"^  ([a-z][a-z0-9-]*)", first, re.M)
    commands += text.split("OTHER COMMANDS:")[1].split("FLAGS:")[0].split()
    sections, problems = {}, []
    for page in sorted((DOCS / "reference").glob("commands-*.md")):
        name, fenced = None, False
        for line in page.read_text(encoding="utf-8").split("\n"):
            fenced ^= line.startswith("```")
            head = None if fenced else re.match(r"##+ (.*)", line)
            if head and line.startswith("## "):
                name = tuple(re.findall(r"[a-z][a-z0-9-]*", head.group(1)))
                for n in name:
                    sections[n] = [page.name]
            elif name:
                for n in name:
                    sections[n].append(line)
    shared = "".join((DOCS / "reference" / f"{x}.md").read_text(encoding="utf-8") for x in ("targets", "flags"))
    for command in sorted(set(commands)):
        if command not in sections:
            problems.append(f"{command}: no heading for it under docs/reference/")
            continue
        text = "\n".join(sections[command][1:]) + shared
        usage = ask("help", command).split("examples:")[0]
        for flag in sorted(set(re.findall(r"(?<![\w-])--[a-z][a-z0-9-]*", usage))):
            if not re.search(re.escape(flag) + r"(?![\w-])", text):
                problems.append(f"{command}: {flag} is not in {sections[command][0]}")
    return problems


def messages():
    """The messages on the errors page that nothing in the source prints (`…` stands for what varies)."""
    page = DOCS / "reference" / "errors.md"
    code = "".join(re.sub(r"\\\n\s*", "", f.read_text(encoding="utf-8")) for f in sorted((ROOT / "src").rglob("*.rs")))
    code = code.replace('\\"', '"')
    bad = []
    for row in re.findall(r"^\| (`.*?) \|", page.read_text(encoding="utf-8"), re.M):
        for message in re.findall(r"`([^`]+)`", row):
            for piece in (x.strip() for x in message.split(SKIP)):
                if len(piece) > 3 and not piece.startswith("net::ERR_") and piece not in code:
                    bad.append(f"errors.md: `{piece}`: nothing in src/ prints this")
    return bad


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--binary", required=True, help="the navigera to run")
    ap.add_argument("--write", action="store_true", help="put what a command prints where the page has `?`")
    ap.add_argument("--reference", action="store_true", help="check the reference against the binary's help")
    ap.add_argument("--jobs", type=int, default=4, help="pages run at once (default 4)")
    ap.add_argument("pages", nargs="*", help="pages, or folders of them (default: docs)")
    a = ap.parse_args()
    binary = pathlib.Path(a.binary).resolve()
    bad = 0
    if a.reference:
        problems = reference(str(binary)) + messages()
        for p in problems:
            print(f"reference: {p}")
        print(f"reference: {len(problems)} missing" if problems else "reference: every command and option is there")
        bad += len(problems)
        if not a.pages:
            sys.exit(1 if bad else 0)
    named = [pathlib.Path(p).resolve() for p in a.pages] or [DOCS]
    pages = [page for p in named for page in (sorted(p.rglob("*.md")) if p.is_dir() else [p])]
    for page in pages:
        if not page.is_file():
            ap.error(f"there is no page {page}; name it from here, like docs/guides/mock.md")
    with concurrent.futures.ThreadPoolExecutor(a.jobs) as pool:
        results = list(pool.map(lambda page: run_page(page, binary, a.write), pages))
    for page, done in zip(pages, results):
        if done is None:
            continue
        count, problems, without = done
        bad += len(problems)
        print(f"{page.relative_to(ROOT)}: {count} commands, {len(problems)} not as shown" if problems
              else f"{page.relative_to(ROOT)}: {count} commands, all as shown"
              + "".join(f"; the ones on {x} were not run: it isn't installed" for x in without))
        for p in problems:
            print("  " + p)
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
