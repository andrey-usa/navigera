#!/usr/bin/env python3
"""Ops stage runner: one matched operation per call, warm session, median of N.

One invocation drives ONE tool through every op, N reps each, in a single
warm session, and prints one JSON line + writes a transcript JSON file.

Ops (all on the ladder fixtures, page_a unless noted):
  goto          goto page_a (warm session, page already loaded)
  fill          fill #q with "widget"
  click         click #search (client-side filter, no navigation)
  click-submit  click #place (form submit, handled by the page script)
  click-first   the same click as click, as the first click in a freshly
                loaded page_a: untimed goto, the tool's own fill of #q and
                click's reset before each rep, then the timed click
  read-text     eval the h1 text ("Search results")
  snapshot      accessibility snapshot of page_a (default output), of a page
                changed since the tool's last read: before each rep the
                page's status line is written (untimed, as the page's own
                click handlers write it) and the page rests, so no rep reads
                the page the last read did (snapshot-again times that)
  snapshot-first
                the same snapshot as the first read of a freshly loaded
                page_a (untimed goto and rest before each rep); each rep
                loads page_a.html?first=<rep>, so no rep reads the page the
                last read did: a tool that keeps its last read (navigera's
                WebDriver engines print it again when the page answers the
                same) reads this one whole
  snapshot-again
                the same snapshot as the second read of a freshly loaded
                page_a, before any action: untimed goto, the tool's own
                first snapshot and a rest before each rep
  click-after-read
                the same click as click-submit, after the tool's own read:
                click-submit's reset, then the tool's own snapshot and a
                rest before each rep (untimed), then the timed click
  click-other   click #save on page_d (page_a's listing plus two buttons
                one handler on their parent serves, no navigation), after
                the tool's own click on the other one, #share (untimed,
                checked), a reset of the status line, the tool's own
                snapshot and a rest. An agent rarely clicks one element
                twice running; the other click cells do, so what a tool
                leaves on the element it clicked costs them nothing
  screenshot    screenshot to a file, at the tool's own default viewport
  screenshot-720
                the same capture after the tool's own resize command set a
                1280x720 viewport (untimed setup, undone after the rep), so
                every tool captures the same pixels
  form-batch    fill #cust "ada", fill #qty "2", click #place, eval #status
                — one call for tools with a batch command (navigera batch,
                agent-browser batch --bail), four calls otherwise.
  click-large   click #more on page_c (~60,000 elements, 40 open shadow
                roots; no navigation), a later click: the page is loaded
                and clicked once (untimed) before the reps
  click-large-first
                the same click as the first action on a freshly loaded
                page_c (untimed goto before each rep)
  goto-later    goto's call and check, as the round's last op: a goto in a
                session that has run every other op (goto times the first
                ops after launch); it draws goto's rest offsets, so the two
                cells differ only in where the round runs them

Timing is the wall of the call itself: one CLI process (or one MCP
tools/call) per op, against the warm session — the way an agent's tool
calls drive a browser. Session start, state resets between reps and
verification reads are untimed setup, reported separately in the transcript.

Each op is matched: same page, same element, same expected value, for every
tool. A rep whose verification fails is recorded failed (with the reason),
not silently dropped. A tool that cannot perform an op at all records the op
as not run, with the reason — never as a zero.

Output mode: every tool is measured in its DEFAULT output mode (navigera
compact, agent-browser text, playwright-cli text, MCP over JSON-RPC which
is its only interface, browser-use exec). Where a default is a plain value
it is parsed as printed (a JSON scalar when it parses, else the raw text);
where playwright-cli wraps the value in a "### Result" block, the block is
extracted. No tool is switched into a machine mode for any op, so no
per-op footnote is needed. NAVIGERA_OUTPUT is stripped from this process
so a stray NAVIGERA_OUTPUT=json in the parent cannot switch navigera out
of its default mode. Verification reads are untimed, outside the timed
call, for every tool including browser-use. Snapshot checks assert the
page's known heading ("Search results") and the Search button are present;
screenshot checks fully decode the PNG (chunk CRCs, IDAT decompression,
exact raster size, every scanline filter byte 0-4) and assert its dimensions equal the session's live
viewport, read untimed; screenshot-720 also asserts that viewport is 1280x720.
Both record the PNG's size and the devicePixelRatio it was taken at.

Preflight (bench_harness_checks): the fixture pages are fetched over HTTP
before any tool runs; a 404 or an empty served directory aborts the run.

Usage: ops_agent.py --tool {nv,ab,pw,pwmcp,cdmcp,bu} --reps 10 --out DIR
  --session NAME [--navigera PATH] [--chrome PATH] [--browser-use PATH]
  [--own-browser]

Firefox library arms (pwff-node, pwff-bun, ppff, wdioff, vibiumff) use a
persistent Node/Bun endpoint. Wall time includes the JSON-line control pipe;
setup and verification remain untimed. Their form-batch is four library calls
in one control request, not four CLI starts. --tool nv --engine firefox uses
the same navigera CLI checks as Chrome, on NAVIGERA_FIREFOX or the binary
--firefox names (the ladder passes VIBIUM_FIREFOX for the arm on Vibium's
build).

Env: LADDER_BASE (fixture server base URL), CHROME_BIN, NAVIGERA,
NAVIGERA_FIREFOX (runner Firefox; Playwright and Vibium use managed builds),
VIBIUM_FIREFOX (the Firefox Vibium manages, to name that build).
"""
import argparse
import json
import os
import random
import re
import struct
import subprocess
import sys
import tempfile
import time
import zlib
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from cli_agent import Mcp, mcp_json, ref_for, run, uid_for  # noqa: E402

# navigera is measured in its default (compact) output.
# Strip NAVIGERA_OUTPUT so a stray NAVIGERA_OUTPUT=json in the parent
# process cannot switch it into JSON mode. cli_agent.py sets the same
# default at import (for the other scenarios); the pop here, after the
# imports, wins for this process.
os.environ.pop("NAVIGERA_OUTPUT", None)


def parse_scalar(text: str):
    """Parse a tool's printed scalar value: JSON when it parses, else raw text.

    navigera compact eval prints the bare value ("Search results", "250");
    agent-browser default eval prints a JSON scalar ('"Search results"').
    Both reduce to the same Python value here.
    """
    t = text.strip()
    try:
        return json.loads(t)
    except Exception:
        return t


def parse_pw_result(out: str):
    """Extract playwright-cli's default eval value from its "### Result" block."""
    lines = out.splitlines()
    try:
        i = lines.index("### Result")
    except ValueError:
        raise RuntimeError(
            f"playwright-cli eval: no '### Result' block in {out[:300]!r}")
    buf = []
    for ln in lines[i + 1:]:
        if ln.startswith("###"):
            break
        buf.append(ln)
    return parse_scalar("\n".join(buf))


# PNG colour types -> channels; valid bit depths per type (RFC 2083).
_PNG_CHANNELS = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}
_PNG_DEPTHS = {0: (1, 2, 4, 8, 16), 2: (8, 16), 3: (1, 2, 4, 8),
               4: (8, 16), 6: (8, 16)}
# Adam7 passes: (x0, y0, dx, dy).
_PNG_ADAM7 = ((0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4),
              (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2))


def _png_raster_bytes(width, height, bit_depth, color_type, interlace):
    """Exact decompressed IDAT length for a PNG (one filter byte per row)."""
    bpp = _PNG_CHANNELS[color_type] * bit_depth  # bits per pixel

    def row_bytes(w):
        return (w * bpp + 7) // 8

    if interlace == 0:
        return height * (1 + row_bytes(width))
    total = 0
    for x0, y0, dx, dy in _PNG_ADAM7:
        pw = (width - x0 + dx - 1) // dx if width > x0 else 0
        ph = (height - y0 + dy - 1) // dy if height > y0 else 0
        total += ph * (1 + row_bytes(pw))
    return total


def _png_validate_filters(raw, width, height, bit_depth, color_type, interlace):
    """Every scanline's filter byte must be 0-4 (RFC 2083).

    Walks the decompressed raster with the same row layout as
    _png_raster_bytes, so the offsets are only valid after the length
    check has passed. Raises ValueError naming the offending byte.
    """
    bpp = _PNG_CHANNELS[color_type] * bit_depth

    def row_bytes(w):
        return (w * bpp + 7) // 8

    def check_rows(offset, rows, rb):
        for i in range(rows):
            f = raw[offset + i * (1 + rb)]
            if f > 4:
                raise ValueError(
                    f"has an invalid row-filter byte {f} "
                    f"(valid filters are 0-4)")
        return offset + rows * (1 + rb)

    if interlace == 0:
        check_rows(0, height, row_bytes(width))
        return
    offset = 0
    for x0, y0, dx, dy in _PNG_ADAM7:
        pw = (width - x0 + dx - 1) // dx if width > x0 else 0
        ph = (height - y0 + dy - 1) // dy if height > y0 else 0
        offset = check_rows(offset, ph, row_bytes(pw))


def png_dimensions(path: Path) -> tuple[int, int]:
    """Decode a PNG for real and return its dimensions (stdlib only).

    Verifies the signature, walks every chunk checking its CRC, requires
    IHDR first and at least one IDAT, then zlib-decompresses the IDAT
    stream and checks the decompressed raster is exactly the size IHDR
    implies, with every scanline's filter byte in 0-4. A header-only
    fake (signature + IHDR + IEND, no image data), a truncated file,
    garbage IDAT data, or a raster with an invalid filter byte fails
    here; a screenshot that is not a decodable image of the size it
    claims cannot pass. No Pillow dependency, so the check runs the same
    on CI runners.
    """
    data = path.read_bytes()
    if len(data) < 8 or data[:8] != b"\x89PNG\r\n\x1a\n":
        raise RuntimeError(f"screenshot: {path} is not a PNG")
    pos = 8
    width = height = bit_depth = color_type = interlace = None
    idat = bytearray()
    seen_plte = seen_iend = False
    first = True
    while pos + 8 <= len(data):
        length, ctype = struct.unpack(">I4s", data[pos:pos + 8])
        end = pos + 12 + length
        if end > len(data):
            raise RuntimeError(f"screenshot: {path} has a truncated {ctype!r} chunk")
        chunk = data[pos + 8:pos + 8 + length]
        crc, = struct.unpack(">I", data[pos + 8 + length:end])
        if zlib.crc32(ctype + chunk) & 0xFFFFFFFF != crc:
            raise RuntimeError(f"screenshot: {path} has a bad CRC in its {ctype!r} chunk")
        if first and ctype != b"IHDR":
            raise RuntimeError(f"screenshot: {path} has no IHDR chunk first")
        first = False
        if ctype == b"IHDR":
            (width, height, bit_depth, color_type, comp, filt,
             interlace) = struct.unpack(">IIBBBBB", chunk)
            if comp != 0 or filt != 0 or interlace not in (0, 1):
                raise RuntimeError(f"screenshot: {path} has an unsupported IHDR")
            if (color_type not in _PNG_DEPTHS
                    or bit_depth not in _PNG_DEPTHS[color_type]):
                raise RuntimeError(
                    f"screenshot: {path} has an invalid colour type/depth "
                    f"{color_type}/{bit_depth}")
            if width <= 0 or height <= 0:
                raise RuntimeError(f"screenshot: {path} has bad dimensions {width}x{height}")
        elif ctype == b"PLTE":
            seen_plte = True
        elif ctype == b"IDAT":
            idat += chunk
        elif ctype == b"IEND":
            seen_iend = True
            pos = end
            break
        pos = end
    if width is None:
        raise RuntimeError(f"screenshot: {path} has no IHDR chunk")
    if not seen_iend:
        raise RuntimeError(f"screenshot: {path} is truncated (no IEND trailer)")
    if pos != len(data):
        raise RuntimeError(f"screenshot: {path} has trailing data after IEND")
    if color_type == 3 and not seen_plte:
        raise RuntimeError(f"screenshot: {path} is a palette image with no PLTE")
    if not idat:
        raise RuntimeError(f"screenshot: {path} has no IDAT chunk (no image data)")
    dec = zlib.decompressobj()
    try:
        raw = dec.decompress(bytes(idat))
        raw += dec.flush()
    except zlib.error as e:
        raise RuntimeError(f"screenshot: {path} has undecodable IDAT data ({e})")
    if not dec.eof or dec.unused_data:
        raise RuntimeError(f"screenshot: {path} has a truncated or padded zlib stream")
    expected = _png_raster_bytes(width, height, bit_depth, color_type, interlace)
    if len(raw) != expected:
        raise RuntimeError(
            f"screenshot: {path} decodes to {len(raw)} raster bytes, "
            f"expected {expected} for {width}x{height}")
    try:
        _png_validate_filters(raw, width, height, bit_depth, color_type, interlace)
    except ValueError as e:
        raise RuntimeError(f"screenshot: {path} {e}")
    return width, height


def check_screenshot_png(path: Path, expected_w: int, expected_h: int) -> tuple[int, int]:
    """Decode the screenshot PNG and assert it is the expected size."""
    w, h = png_dimensions(path)
    if (w, h) != (expected_w, expected_h):
        raise RuntimeError(
            f"screenshot: {path} is {w}x{h}, expected {expected_w}x{expected_h}")
    return w, h


def assert_snapshot_known_elements(text: str):
    """The snapshot must name the page's known heading and the Search button."""
    if "Search results" not in text:
        raise RuntimeError("snapshot: heading 'Search results' not present")
    if not re.search(r'button\s+"?Search"?', text):
        raise RuntimeError("snapshot: button 'Search' not present")

FIXTURES = HERE.parent / "fixtures"
# How long the page rests after a state reset before the timed call.
SETUP_REST_S = 0.15
# Chrome answers a capture (and anything else that waits for a frame) on
# its 60 Hz frame grid, and every Chrome on a machine shares that grid.
# A fixed rest (0.15 s is exactly 9 frames) lands each tool's call at the
# same phase of the grid every rep, so a cell would measure where its own
# overhead falls on the grid of that CPU (one frame or two), not the call.
# Each rest before a timed call therefore adds an offset drawn from
# U[0, FRAME_S): one seeded sequence per op, the same for every tool
# (paired: every tool meets the same phases), recorded in the transcript.
FRAME_S = 1 / 60

OPS = ("goto", "fill", "click", "click-submit", "read-text", "snapshot",
       "screenshot", "screenshot-720", "form-batch", "click-first", "snapshot-first",
       "snapshot-again", "click-after-read", "click-other", "click-large",
       "click-large-first", "goto-later")
# The ops whose timed call follows a rest of their own (a reset's, a
# resize's or a load's); the others get the rep's offset as their rest.
OWN_REST_OPS = ("fill", "click", "click-submit", "snapshot", "screenshot-720", "form-batch",
                "click-first", "snapshot-first", "snapshot-again", "click-after-read",
                "click-other", "click-large", "click-large-first")
# The ops on page_c.
# They run last but goto-later (a goto, which loads page_a afresh): after a visit to page_c, every tool's snapshot of page_a
# took longer (locally navigera 8.3 -> 21.9 ms, agent-browser 33.6 -> 57.0),
# so ahead of the other ops they would change those cells, not measure them.
LARGE_OPS = ("click-large", "click-large-first")
# Every op on a page other than page_a: the same way back after each.
AWAY_OPS = LARGE_OPS + ("click-other",)
# An op timed as another one is, later in the round, draws that op's rest
# offsets: its cell and the other's are paired rep by rep.
REST_AS = {"goto-later": "goto"}
# After an untimed goto to page_c, before the next call: the page has
# loaded, and an agent's next call comes a model turn later.
LOAD_REST_S = 0.3
# The one viewport screenshot-720 sets in every tool, in CSS pixels.
SHOT_720 = (1280, 720)
# The captures browser-use's tab may take for two equal viewport reads
# before screenshot-720's resize (bu_settled_viewport).
BU_SETTLE_READS = 6

TITLE = "(() => document.title)()"
HEADING = "(() => document.querySelector('h1').textContent)()"
STATUS = "(() => document.getElementById('status').textContent)()"
Q_VALUE = "(() => document.getElementById('q').value)()"
VISIBLE = "(() => document.querySelectorAll('.card:not(.hidden)').length)()"
PLACED = "(() => window.__placed || 0)()"
URL = "(() => location.href)()"
# click-first's check: the filtered count, then 1 when the document holds
# no mark from an earlier rep (a new document), 0 when it does; marks it.
FIRST_STATE = ("(() => [document.querySelectorAll('.card:not(.hidden)').length, "
               "window.__clickFirstSeen ? 0 : (window.__clickFirstSeen = 1)].join('|'))()")
# snapshot-first's check: 1 when the document holds no mark from an earlier
# rep (a new document), 0 when it does; marks it. Then the URL's query, the
# rep's own.
SNAP_FIRST_STATE = ("(() => (window.__snapFirstSeen ? 0 : (window.__snapFirstSeen = 1)) "
                    "+ '|' + location.search)()")
# snapshot-again's check, the same with its own mark.
SNAP_AGAIN_STATE = "(() => window.__snapAgainSeen ? 0 : (window.__snapAgainSeen = 1))()"
# page_c's state in one read: title, element count, open shadow roots,
# #status, whether #more's row is marked, path. Single quotes only: the
# browser-use route passes the expression inside a double-quoted string.
LARGE_STATE = ("(() => [document.title, document.getElementsByTagName('*').length, "
               "Array.prototype.filter.call(document.getElementsByTagName('x-card'), "
               "e => e.shadowRoot && e.shadowRoot.mode === 'open').length, "
               "document.getElementById('status').textContent, "
               "document.getElementById('{row}').classList.contains('on'), "
               "location.pathname].join('|'))()")
# The per-rep read of click-large: #status, the marked row, path.
LARGE_AFTER = ("(() => [document.getElementById('status').textContent, "
               "document.getElementById('{row}').classList.contains('on'), "
               "location.pathname].join('|'))()")
# click-other's state on page_d: the last button its handler named, how
# many clicks it saw since the reset, path.
OTHER_STATE = ("(() => [document.getElementById('status').textContent, "
               "window.__acts || 0, location.pathname].join('|'))()")
VIEWPORT = ("(() => window.innerWidth + 'x' + window.innerHeight + '@' "
            "+ window.devicePixelRatio)()")

# The buttons the ops click, id -> accessible name.
BUTTONS = {"search": "Search", "place": "Place order", "more": "More",
           "save": "Save list", "share": "Share list"}

# The browser-use harness's documented AX-click workflow (from its skill):
# AX tree -> DOM box model -> click_at_xy. Reused for its click ops.
BU_CLICK = '''
def _nm(n):
    v = n.get("name")
    return v.get("value") if isinstance(v, dict) else v
def _rl(n):
    v = n.get("role")
    return v.get("value") if isinstance(v, dict) else v
def click_named(name, role="button"):
    nodes = cdp("Accessibility.getFullAXTree")["nodes"]
    hits = [n for n in nodes if _nm(n) == name and _rl(n) == role]
    assert hits, "no AX node " + name
    q = cdp("DOM.getBoxModel", backendNodeId=hits[0]["backendDOMNodeId"])["model"]["content"]
    click_at_xy(sum(q[0::2]) / 4, sum(q[1::2]) / 4)
'''


def preflight(base: str, expected: dict) -> None:
    """Fetch each fixture page over HTTP before any tool runs."""
    for page in ("page_a.html", "page_b.html", "page_c.html", "page_d.html"):
        url = f"{base}/{page}"
        try:
            with urllib.request.urlopen(url, timeout=10) as r:
                body = r.read()
        except Exception as e:
            raise RuntimeError(f"preflight: {url} did not serve: {e}")
        if r.status != 200:
            raise RuntimeError(f"preflight: {url} returned {r.status}")
        if not body:
            raise RuntimeError(f"preflight: {url} served an empty page")
    print(f"preflight: {base}/page_a.html, page_b.html, page_c.html and page_d.html serve over HTTP",
          flush=True)


def rest_offsets(seed: int, op: str, n: int) -> list[float]:
    """The first n rest offsets (s, each in [0, FRAME_S)) of op's reps for
    this seed: a function of (seed, op, rep) only, so every tool and both
    rounds of the ladder draw the same offset for the same rep."""
    rng = random.Random(f"{seed}/{op}")
    return [rng.random() * FRAME_S for _ in range(n)]


def median(xs: list[float]) -> float:
    s = sorted(xs)
    n = len(s)
    return s[n // 2] if n % 2 else (s[n // 2 - 1] + s[n // 2]) / 2


class Tool:
    """One agent tool's warm session: start, one call per op, close."""

    def __init__(self, args, base: str, expected: dict, out_dir: Path):
        self.name = args.tool
        self.library = args.tool in ("pwff-node", "pwff-bun", "ppff", "wdioff", "vibiumff")
        self.peer = None
        self.browser_info = {}
        self.peer_ready = False
        self.tag = args.tag or args.tool
        self.args = args
        self.base = base
        self.expected = expected
        self.out_dir = out_dir
        self.session = args.session
        self.calls: list[dict] = []  # transcript: every call, timed or not
        self.mcp: Mcp | None = None
        self.cwd: str | None = None
        self._refs: dict[str, str] = {}  # pwmcp: element -> ref
        self._uids: dict[str, str] = {}  # cdmcp: element -> uid
        self._bu_chrome: subprocess.Popen | None = None
        self._bu_port: int | None = None
        # What a screenshot op captured in its last passing rep (PNG size,
        # viewport, devicePixelRatio); run_op collects it per op.
        self.shot_info: dict = {}
        self._before_resize: tuple[int, int] = (0, 0)  # screenshot-720's undo
        # click-large: page_c is loaded and was clicked once (untimed).
        self._large_warm = False
        # click-other: page_d is loaded.
        self._page_d = False
        # Set when a page_c op could not return the session to page_a.
        self.lost_page = ""
        # The current rep's rest offset (s); rest() adds it.
        self.jitter_s = 0.0
        # The current rep's index in its cell, over the rounds (run_op).
        self.rep_index = 0
        # The MCP tools' last snapshot text (snapshot_call), else None.
        self.last_snap = None

    # -- generic plumbing -------------------------------------------------
    def log(self, kind: str, op: str, ms: float | None, ok: bool, detail: str = ""):
        self.calls.append({"kind": kind, "op": op, "ms": ms, "ok": ok,
                           "detail": detail[:500]})

    def cli(self, argv: list[str], env: dict, op: str, stdin: str | None = None,
            cwd: str | None = None) -> tuple[float, str]:
        """One timed CLI call; raises RuntimeError (via run) on failure."""
        try:
            ms, out = run(argv, env, cwd, stdin)
        except Exception as e:
            self.log("timed" if op in OPS else op, op, None, False, str(e))
            raise
        self.log("timed" if op in OPS else op, op, ms, True)
        return ms, out

    def library_call(self, op: str, *, phase=None, log_as=None, **params):
        import select
        if not self.peer or self.peer.poll() is not None:
            raise RuntimeError("Firefox library endpoint is not running")
        t0 = time.perf_counter()
        self.peer.stdin.write(json.dumps({"op": op, **params}) + "\n")
        self.peer.stdin.flush()
        if not select.select([self.peer.stdout], [], [], 120)[0]:
            raise RuntimeError(f"Firefox library {op} timed out")
        reply = json.loads(self.peer.stdout.readline())
        ms = (time.perf_counter() - t0) * 1000
        label = log_as or op
        self.log(phase or ("timed" if label in OPS else "verify"), label, ms, reply.get("ok", False))
        if not reply.get("ok"):
            raise RuntimeError(reply.get("error", "library call failed"))
        return ms, reply.get("value")

    # -- session lifecycle -------------------------------------------------
    def start(self):
        if self.library:
            import select
            runtime = "bun" if self.name == "pwff-bun" else "node"
            kind = {"pwff-node": "playwright", "pwff-bun": "playwright",
                    "ppff": "puppeteer", "wdioff": "webdriverio", "vibiumff": "vibium"}[self.name]
            self.peer = subprocess.Popen(
                [runtime, str(Path(__file__).with_name("firefox_library.mjs")), kind],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=sys.stderr,
                text=True, start_new_session=True)
            if not select.select([self.peer.stdout], [], [], 120)[0]:
                raise RuntimeError("Firefox library startup timed out")
            reply = json.loads(self.peer.stdout.readline())
            if not reply.get("ok"):
                raise RuntimeError(reply.get("error", "library startup failed"))
            self.browser_info = reply["info"]
            self.peer_ready = True
            self.library_call("goto", url=f"{self.base}/page_a.html", phase="setup")
        elif self.name in ("nv",):
            exe = self.args.navigera or os.environ["NAVIGERA"]
            if self.args.engine == "firefox":
                argv = [exe, "--session", self.session, "start", "--engine", "firefox",
                        "--executable", self.firefox_binary()]
            else:
                chrome = self.args.chrome or os.environ["CHROME_BIN"]
                argv = [exe, "--session", self.session, "start", "--chromium", chrome]
            if self.args.own_browser:
                argv.append("--own-browser")
            ms, _ = self.cli(argv, dict(os.environ), "start")
            self.log("setup", "start", ms, True, "navigera session start")
            # Every other arm's start opens page_a (a library goto,
            # agent-browser and playwright-cli open, the MCPs' navigate,
            # browser-use new_tab), so the browser's first navigation is
            # their untimed setup. navigera's start opens nothing: without
            # this its first timed goto per round was that first navigation,
            # not a goto in a warm session with the page already loaded.
            self.goto_setup(f"{self.base}/page_a.html")
        elif self.name == "ab":
            exe = os.environ.get("AGENT_BROWSER", "agent-browser")
            env = dict(os.environ)
            env.setdefault("AGENT_BROWSER_EXECUTABLE_PATH",
                           self.args.chrome or os.environ.get("CHROME_BIN", ""))
            env.setdefault("AGENT_BROWSER_ARGS", "--no-sandbox")
            ms, _ = self.cli([exe, "--session", self.session, "--json",
                              "open", f"{self.base}/page_a.html"], env, "start")
            self.log("setup", "start", ms, True, "agent-browser open")
        elif self.name == "pw":
            exe = os.environ.get("PLAYWRIGHT_CLI", "playwright-cli")
            self.cwd = tempfile.mkdtemp(prefix="pwops-")
            os.makedirs(os.path.join(self.cwd, ".playwright"))
            with open(os.path.join(self.cwd, ".playwright", "cli.config.json"), "w") as f:
                json.dump({"browser": {"browserName": "chromium", "launchOptions": {
                    "executablePath": self.args.chrome or os.environ["CHROME_BIN"],
                    "headless": True, "chromiumSandbox": False}},
                    "outputDir": self.cwd}, f)
            ms, _ = self.cli([exe, f"-s={self.session}", "open",
                              f"{self.base}/page_a.html"], dict(os.environ),
                             "start", cwd=self.cwd)
            self.log("setup", "start", ms, True, "playwright-cli open")
        elif self.name in ("pwmcp", "cdmcp"):
            chrome = self.args.chrome or os.environ["CHROME_BIN"]
            cwd = tempfile.mkdtemp(prefix=f"{self.name}-ops-")
            self.cwd = cwd
            if self.name == "pwmcp":
                exe = os.environ.get("PLAYWRIGHT_MCP", "playwright-mcp")
                argv = [exe, "--headless", "--browser", "chromium",
                        "--executable-path", chrome, "--isolated", "--no-sandbox",
                        "--output-dir", cwd]
            else:
                exe = os.environ.get("CHROME_DEVTOOLS_MCP", "chrome-devtools-mcp")
                # Filesystem tools are restricted to the OS temp dir unless
                # a workspace is configured; take_screenshot writes its file
                # into the ops out dir, so that dir must be a workspace root.
                # Absolute: the server resolves paths against its own cwd
                # (the temp dir below), so a relative out dir named a root
                # that does not exist, and the screenshot went under the
                # temp dir while the check looked here (run 43068761390,
                # 0/10 "missing or empty").
                argv = [exe, "--headless", "--executable-path", chrome, "--isolated",
                        "--chrome-arg=--no-sandbox", "--no-usage-statistics",
                        "--workspace", str(self.out_dir.resolve())]
            t0 = time.perf_counter()
            self.mcp = Mcp(argv, dict(os.environ), cwd)
            self.log("setup", "start", (time.perf_counter() - t0) * 1000, True,
                     f"{self.name} MCP server start")
            self._mcp_goto()
            self._mcp_resolve()
        elif self.name == "bu":
            self._bu_start()
        else:
            raise RuntimeError(f"unknown tool {self.name}")

    def close(self):
        try:
            if self.library:
                import signal
                if self.peer:
                    try:
                        if self.peer_ready:
                            self.library_call("close", phase="close")
                            self.peer.stdin.close()
                            self.peer.wait(timeout=15)
                    finally:
                        # This endpoint owns its process group, never another arm's browser.
                        try:
                            os.killpg(self.peer.pid, signal.SIGKILL)
                        except ProcessLookupError:
                            pass
                        self.peer.wait()
            elif self.name == "nv":
                exe = self.args.navigera or os.environ["NAVIGERA"]
                if self.args.engine == "firefox":
                    self.record_firefox_build()
                ms, _ = self.cli([exe, "--session", self.session, "quit"],
                                 dict(os.environ), "close")
                self.log("setup", "close", ms, True, "")
            elif self.name == "ab":
                exe = os.environ.get("AGENT_BROWSER", "agent-browser")
                ms, _ = self.cli([exe, "--session", self.session, "--json", "close"],
                                 dict(os.environ), "close")
                self.log("setup", "close", ms, True, "")
            elif self.name == "pw":
                exe = os.environ.get("PLAYWRIGHT_CLI", "playwright-cli")
                ms, _ = self.cli([exe, f"-s={self.session}", "close"],
                                 dict(os.environ), "close", cwd=self.cwd)
                self.log("setup", "close", ms, True, "")
            elif self.name == "pwmcp":
                assert self.mcp
                t0 = time.perf_counter()
                self._mcp_call("browser_close", {}, "close")
                self.log("setup", "close", (time.perf_counter() - t0) * 1000, True, "")
                self.mcp.close()
            elif self.name == "cdmcp":
                assert self.mcp
                t0 = time.perf_counter()
                self.mcp.close()
                self.log("setup", "close", (time.perf_counter() - t0) * 1000, True, "")
            elif self.name == "bu":
                self._bu_stop()
        except Exception as e:
            self.log("setup", "close", None, False, str(e))

    def firefox_binary(self) -> str:
        return getattr(self.args, "firefox", "") or os.environ["NAVIGERA_FIREFOX"]

    def record_firefox_build(self):
        """browser_info for a navigera Firefox arm, like the library arms'.

        Read after the timed ops, at close, so the arm's timed path is the
        same with or without it: the user agent (what Vibium's arm records)
        and the binary's own version (the user agent drops the patch level).
        """
        binary = self.firefox_binary()
        build = ("Vibium managed Firefox" if binary == os.environ.get("VIBIUM_FIREFOX")
                 else "runner Firefox" if binary == os.environ.get("NAVIGERA_FIREFOX")
                 else "Firefox given by --firefox")
        info = {"browser_build": build}
        try:
            info["browser"] = str(self.eval_value("navigator.userAgent"))
        except Exception as e:
            info["browser_error"] = " ".join(str(e).split())[:200]
        try:
            r = subprocess.run([binary, "--version"], capture_output=True, text=True, timeout=30)
            info["binary_version"] = (r.stdout or r.stderr).strip()
        except Exception as e:
            info["binary_version_error"] = " ".join(str(e).split())[:200]
        self.browser_info = info

    # -- browser-use (harness CLI) session --------------------------------
    def _bu_start(self):
        chrome = self.args.chrome or os.environ["CHROME_BIN"]
        exe = self.args.browser_use or os.environ.get("BROWSER_USE") or "browser-use"
        import socket
        s = socket.socket()
        s.bind(("127.0.0.1", 0))
        self._bu_port = s.getsockname()[1]
        s.close()
        user_data = tempfile.mkdtemp(prefix="buops-")
        self._bu_chrome = subprocess.Popen(
            [chrome, "--headless=new", "--no-sandbox", "--disable-gpu",
             f"--remote-debugging-port={self._bu_port}",
             f"--user-data-dir={user_data}", "about:blank"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            try:
                with urllib.request.urlopen(
                        f"http://127.0.0.1:{self._bu_port}/json/version", timeout=2) as r:
                    if r.status == 200:
                        break
            except Exception:
                time.sleep(0.2)
        else:
            raise RuntimeError("browser-use: throwaway Chrome did not expose CDP in 30s")
        env = dict(os.environ, BU_CDP_URL=f"http://127.0.0.1:{self._bu_port}",
                   BU_NAME=f"ops-{os.getpid()}", BH_TAB_MARKER="0")
        self._bu_env = env
        self._bu_exe = exe
        # First navigation is new_tab (the harness skill's rule), then the
        # daemon keeps the tab across invocations.
        ms, out = self._bu_exec(
            f'new_tab("{self.base}/page_a.html")\nwait_for_load()\n'
            f'print(js("document.title"))\n', "start")
        if self.expected["title_a"] not in out:
            raise RuntimeError(f"browser-use: first navigation did not land: {out[:300]}")
        self.log("setup", "start", ms, True, "browser-use new_tab + attach")

    def _bu_stop(self):
        if self._bu_chrome:
            self._bu_chrome.terminate()
            try:
                self._bu_chrome.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self._bu_chrome.kill()
            self._bu_chrome = None

    def _bu_exec(self, code: str, op: str) -> tuple[float, str]:
        t0 = time.perf_counter()
        p = subprocess.run([self._bu_exe], input=code, capture_output=True,
                           text=True, timeout=120, env=self._bu_env)
        ms = (time.perf_counter() - t0) * 1000.0
        out = (p.stdout + p.stderr).strip()
        if p.returncode != 0:
            self.log("timed" if op in OPS else op, op, ms, False,
                     f"rc={p.returncode}: {out[-800:]}")
            raise RuntimeError(f"browser-use exec rc={p.returncode}: {out[-800:]}")
        self.log("timed" if op in OPS else op, op, ms, True)
        return ms, out

    # -- MCP helpers ---------------------------------------------------------
    def _mcp_goto(self):
        assert self.mcp
        if self.name == "pwmcp":
            self._mcp_call("browser_navigate", {"url": f"{self.base}/page_a.html"}, "start")
        else:
            self._cd_goto(f"{self.base}/page_a.html")

    def _cd_goto(self, url: str, op: str = "start"):
        """chrome-devtools-mcp navigate, with its --page-id-routing."""
        assert self.mcp
        if "pageId" in self.mcp.schemas.get("navigate_page", {}):
            text = self.mcp.tool("list_pages", {})[1]
            m = re.search(r"^(\d+): .*\[selected\]", text, re.M)
            if m:
                self._cd_page = int(m.group(1))
        args = {"type": "url", "url": url}
        if "pageId" in self.mcp.schemas.get("navigate_page", {}) and getattr(self, "_cd_page", None) is not None:
            args["pageId"] = self._cd_page
        self._mcp_call("navigate_page", args, op)

    def _mcp_call(self, tool_name: str, tool_args: dict, op: str) -> tuple[float, str]:
        """One timed MCP tools/call (or a setup/verify call when op says so)."""
        assert self.mcp
        try:
            ms, text = self.mcp.tool(tool_name, tool_args)
        except Exception as e:
            self.log("timed" if op in OPS else op, op, None, False, str(e))
            raise
        self.log("timed" if op in OPS else op, op, ms, True)
        return ms, text

    def _mcp_snapshot_text(self, op: str = "verify") -> str:
        assert self.mcp
        if self.name == "pwmcp":
            return self._mcp_call("browser_snapshot", {}, op)[1]
        return self._cd_call("take_snapshot", {}, op)[1]

    def _cd_call(self, tool_name: str, tool_args: dict, op: str = "verify") -> tuple[float, str]:
        """chrome-devtools-mcp tool call, adding pageId when the schema wants it.

        Returns (ms, text), like _mcp_call. The text is scanned for the
        "[selected]" page marker so the page id stays current.
        """
        assert self.mcp
        if "pageId" in self.mcp.schemas.get(tool_name, {}) and getattr(self, "_cd_page", None) is not None:
            tool_args = {**tool_args, "pageId": self._cd_page}
        ms, text = self._mcp_call(tool_name, tool_args, op)
        m = re.search(r"^(\d+): .*\[selected\]", text, re.M)
        if m:
            self._cd_page = int(m.group(1))
        return ms, text

    def _mcp_resolve(self):
        """Resolve the form elements' refs/uids once, from one snapshot.

        The page structure does not change across reps (the filter only
        toggles .hidden on cards; the submit handler only rewrites #status
        text), so refs/uids resolved here stay valid for the session.
        """
        snap = self._mcp_snapshot_text()
        if self.name == "pwmcp":
            if "target" in self.mcp.schemas.get("browser_type", {}):
                return  # selector targets: no snapshot refs needed
            self._refs["q"] = first_textbox_ref(snap)
            self._refs["search"] = ref_for(snap, r'button "Search')
            self._refs["cust"] = ref_for(snap, r'textbox "Name"')
            self._refs["qty"] = ref_for(snap, r'textbox "Qty"')
            self._refs["place"] = ref_for(snap, r'button "Place order"')
        else:
            self._uids["q"] = first_textbox_uid(snap)
            self._uids["search"] = uid_for(snap, r'button "Search')
            self._uids["cust"] = uid_for(snap, r'textbox "Name"')
            self._uids["qty"] = uid_for(snap, r'textbox "Qty"')
            self._uids["place"] = uid_for(snap, r'button "Place order"')

    # Snapshot patterns for the form elements (cdmcp uid / pwmcp ref).
    # #q is the first textbox (no accessible name); the rest match by name.
    MCP_PATTERNS = {"search": r'button "Search', "cust": r'textbox "Name"',
                    "qty": r'textbox "Qty"', "place": r'button "Place order"',
                    "more": r'button "More"', "save": r'button "Save list"',
                    "share": r'button "Share list"'}

    def _mcp_resolve_one(self, element: str, snap: str | None = None):
        """Resolve one element's ref/uid from a fresh snapshot (untimed setup).

        chrome-devtools-mcp uids (and Playwright MCP refs on releases without
        selector targets) are per-snapshot: a navigation, or another snapshot,
        invalidates them. Resolving right before the timed call is the tool's
        own workflow (snapshot, then act) — the snapshot itself is setup, not
        part of the timed op. snap is a snapshot the caller just took, so
        the read before an action is not taken twice.
        """
        if snap is None:
            snap = self._mcp_snapshot_text("setup")
        if self.name == "pwmcp":
            if element == "q":
                self._refs["q"] = first_textbox_ref(snap)
            else:
                self._refs[element] = ref_for(snap, self.MCP_PATTERNS[element])
        else:
            if element == "q":
                self._uids["q"] = first_textbox_uid(snap)
            else:
                self._uids[element] = uid_for(snap, self.MCP_PATTERNS[element])

    def _mcp_eval(self, expr: str, op: str = "verify"):
        assert self.mcp
        fn = f"() => {expr}"
        if self.name == "pwmcp":
            _, text = self._mcp_call("browser_evaluate", {"function": fn}, op)
        else:
            text = self._cd_call("evaluate_script", {"function": fn}, op)[1]
        return mcp_json(text)

    def _mcp_fill(self, element: str, value: str, op: str) -> float:
        assert self.mcp
        if self.name == "pwmcp":
            if "target" in self.mcp.schemas.get("browser_type", {}):
                ms, _ = self._mcp_call("browser_type",
                                       {"target": f"#{element}", "text": value}, op)
            else:
                self._mcp_resolve_one(element)
                ms, _ = self._mcp_call("browser_type",
                                       {"element": element, "ref": self._refs[element],
                                        "text": value}, op)
        else:
            self._mcp_resolve_one(element)
            ms, _ = self._cd_call("fill", {"uid": self._uids[element], "value": value}, op)
        return ms

    def _mcp_click(self, element: str, op: str, snap: str | None = None) -> float:
        assert self.mcp
        if self.name == "pwmcp":
            if "target" in self.mcp.schemas.get("browser_type", {}):
                ms, _ = self._mcp_call("browser_click", {"target": f"#{element}"}, op)
            else:
                self._mcp_resolve_one(element, snap)
                ms, _ = self._mcp_call("browser_click",
                                       {"element": f"{BUTTONS[element]} button",
                                        "ref": self._refs[element]}, op)
        else:
            self._mcp_resolve_one(element, snap)
            ms, _ = self._cd_call("click", {"uid": self._uids[element]}, op)
        return ms

    # -- untimed reads (verification + setup) --------------------------------
    def eval_value(self, expr: str):
        """Untimed eval returning the value (or raw text for bu).

        Each tool is read in its default output mode, like the timed ops:
        navigera compact prints the bare value, agent-browser prints a JSON
        scalar, playwright-cli prints a "### Result" block.
        """
        if self.library:
            return self.library_call("eval", expr=expr)[1]
        if self.name == "nv":
            exe = self.args.navigera or os.environ["NAVIGERA"]
            _, out = self.cli([exe, "--session", self.session, "eval", expr],
                              dict(os.environ), "verify")
            return parse_scalar(out)
        if self.name == "ab":
            exe = os.environ.get("AGENT_BROWSER", "agent-browser")
            _, out = self.cli([exe, "--session", self.session,
                               "eval", expr], dict(os.environ), "verify")
            return parse_scalar(out)
        if self.name == "pw":
            exe = os.environ.get("PLAYWRIGHT_CLI", "playwright-cli")
            _, out = self.cli([exe, f"-s={self.session}", "eval", expr],
                              dict(os.environ), "verify", cwd=self.cwd)
            return parse_pw_result(out)
        if self.name in ("pwmcp", "cdmcp"):
            return self._mcp_eval(expr)
        # bu: js() returns the value; print it. expr is an IIFE
        # "(() => <inner>)()": strip the 7-char prefix "(() => " and the
        # 3-char suffix ")()". Parse the printed line as a scalar, like
        # the other tools' evals: a count prints as "250" but compares
        # against the expected int 250, so the string must become a number.
        _, out = self._bu_exec(f'print(js("{expr[7:-3]}"))\n', "verify")
        return parse_scalar(out.strip().splitlines()[-1]) if out.strip() else ""

    def setup(self, code: str):
        """Untimed state reset between reps (documented setup, not timed)."""
        if self.name in ("pwmcp", "cdmcp"):
            self._mcp_eval(f"(() => {{ {code}; return 1 }})()")
        elif self.name == "bu":
            self._bu_exec(f'js("{code}")\n', "setup")
        else:
            self.eval_value(f"(() => {{ {code}; return 1 }})()")
        # The reset changes the page. An agent's call comes a model turn
        # after the page last changed, never 5 ms after: the page rests
        # first, the same for every tool, untimed.
        self.rest(SETUP_REST_S)

    def rest(self, base_s: float):
        """The untimed rest before a timed call: base_s plus this rep's
        offset on the frame grid (FRAME_S)."""
        time.sleep(base_s + self.jitter_s)

    # -- the ops ---------------------------------------------------------------
    def op_goto(self, rep: int, op: str = "goto"):
        url = f"{self.base}/page_a.html"
        if self.library:
            ms, _ = self.library_call("goto", url=url, log_as=op)
        elif self.name == "nv":
            exe = self.args.navigera or os.environ["NAVIGERA"]
            ms, _ = self.cli([exe, "--session", self.session, "goto", url],
                             dict(os.environ), op)
        elif self.name == "ab":
            exe = os.environ.get("AGENT_BROWSER", "agent-browser")
            ms, _ = self.cli([exe, "--session", self.session,
                              "open", url], dict(os.environ), op)
        elif self.name == "pw":
            exe = os.environ.get("PLAYWRIGHT_CLI", "playwright-cli")
            ms, out = self.cli([exe, f"-s={self.session}", "goto", url],
                               dict(os.environ), op, cwd=self.cwd)
        elif self.name in ("pwmcp", "cdmcp"):
            t0 = time.perf_counter()
            if self.name == "pwmcp":
                assert self.mcp
                self.mcp.tool("browser_navigate", {"url": url})
            else:
                self._cd_goto(url)
            ms = (time.perf_counter() - t0) * 1000
        else:  # bu
            # Timed work is the navigation itself; the title check is the
            # shared untimed verification below, like every other tool.
            ms, _ = self._bu_exec(f'goto_url("{url}")\nwait_for_load()\n', op)
        title = self.eval_value(TITLE)
        if title != self.expected["title_a"]:
            raise RuntimeError(f"{op} verify: title {title!r} != {self.expected['title_a']!r}")
        return ms, 1, ""

    def op_goto_later(self, rep: int):
        # goto's work as the round's last op (OPS): the cost of a goto
        # once the session has run every other op.
        return self.op_goto(rep, "goto-later")

    def fill_q(self, op: str) -> float:
        """Fill #q with "widget", each tool's own fill; timed when op is."""
        if self.library:
            ms, _ = self.library_call("fill", selector="#q", value="widget",
                                      **({} if op in OPS else {"phase": op}))
        elif self.name == "nv":
            exe = self.args.navigera or os.environ["NAVIGERA"]
            ms, _ = self.cli([exe, "--session", self.session, "fill",
                              "--selector", "#q", "--value", "widget"],
                             dict(os.environ), op)
        elif self.name == "ab":
            exe = os.environ.get("AGENT_BROWSER", "agent-browser")
            ms, _ = self.cli([exe, "--session", self.session,
                              "fill", "#q", "widget"], dict(os.environ), op)
        elif self.name == "pw":
            exe = os.environ.get("PLAYWRIGHT_CLI", "playwright-cli")
            ms, out = self.cli([exe, f"-s={self.session}", "fill", "#q", "widget"],
                               dict(os.environ), op, cwd=self.cwd)
        elif self.name in ("pwmcp", "cdmcp"):
            ms = self._mcp_fill("q", "widget", op)
        else:  # bu
            # Timed work is the fill only; the value read is the shared
            # untimed verification, like every other tool.
            ms, _ = self._bu_exec('fill_input("#q", "widget")\n', op)
        return ms

    def op_fill(self, rep: int):
        # Same starting state every rep: clear the box first (untimed setup).
        self.setup("document.getElementById('q').value=''")
        ms = self.fill_q("fill")
        value = self.eval_value(Q_VALUE)
        if value != "widget":
            raise RuntimeError(f"fill verify: value {value!r} != 'widget'")
        return ms, 1, ""

    def click_id(self, element: str, op: str, snap: str | None = None) -> float:
        """Click #element, each tool's own click; timed when op is one of OPS.
        snap: the MCP snapshot just read, for the tools that click by ref."""
        if self.library:
            ms, _ = self.library_call("click", selector=f"#{element}",
                                      **({} if op in OPS else {"phase": op}))
        elif self.name == "nv":
            exe = self.args.navigera or os.environ["NAVIGERA"]
            ms, _ = self.cli([exe, "--session", self.session, "click",
                              "--selector", f"#{element}"], dict(os.environ), op)
        elif self.name == "ab":
            exe = os.environ.get("AGENT_BROWSER", "agent-browser")
            ms, _ = self.cli([exe, "--session", self.session,
                              "click", f"#{element}"], dict(os.environ), op)
        elif self.name == "pw":
            exe = os.environ.get("PLAYWRIGHT_CLI", "playwright-cli")
            ms, _ = self.cli([exe, f"-s={self.session}", "click", f"#{element}"],
                             dict(os.environ), op, cwd=self.cwd)
        elif self.name in ("pwmcp", "cdmcp"):
            ms = self._mcp_click(element, op, snap)
        else:  # bu
            # Timed work is the click only; the reads that check it are the
            # shared untimed verification, like every other tool.
            ms, _ = self._bu_exec(BU_CLICK + f'click_named("{BUTTONS[element]}")\n', op)
        return ms

    def click_search(self, op: str) -> float:
        return self.click_id("search", op)

    # Same starting state for every timed click on #search (untimed setup):
    # the box holds "widget" and every card shows, so the click filters the
    # list each time. Left filtered from the rep before, the click changed
    # nothing on the page, and a tool that reports that (navigera: "nothing
    # changed" after its 200 ms watch) was timed on a wait the others do
    # not make: 19 ms on the first rep, 215 on the rest (run 43068761390).
    SEARCH_RESET = ("document.getElementById('q').value='widget';"
                    "for (const c of document.querySelectorAll('.card.hidden')) "
                    "c.classList.remove('hidden')")

    def op_click(self, rep: int):
        self.setup(self.SEARCH_RESET)
        ms = self.click_search("click")
        visible = self.eval_value(VISIBLE)
        if visible != self.expected["visible_after_filter_widget"]:
            raise RuntimeError(
                f"click verify: visible {visible} != {self.expected['visible_after_filter_widget']}")
        return ms, 1, ""

    def op_click_first(self, rep: int):
        # The first click in a freshly loaded page_a, after the tool's own
        # fill: an agent's fill-then-click on a new document, so the
        # per-document cost of a page's first click is in every rep, not
        # only in each round's first rep of click. The goto, the fill and
        # the reset are untimed; the click is the same as click's.
        self.goto_setup(f"{self.base}/page_a.html")
        self.fill_q("setup")
        self.setup(self.SEARCH_RESET)
        ms = self.click_search("click-first")
        # One untimed read: the filtered count, and whether this document
        # is new (no mark from an earlier rep), then the mark is set.
        got = str(self.eval_value(FIRST_STATE))
        want = f"{self.expected['visible_after_filter_widget']}|1"
        if got != want:
            raise RuntimeError(f"click-first verify: visible|new document {got!r} != {want!r}")
        return ms, 1, ""

    # click-submit's starting state every rep: the status and the counter
    # cleared (untimed).
    PLACE_RESET = "document.getElementById('status').textContent=''; window.__placed=0"

    def click_place(self, op: str, snap: str | None = None) -> float:
        return self.click_id("place", op, snap)

    def check_placed(self, op: str):
        """Untimed: one order placed by the click, and no navigation."""
        placed = self.eval_value(PLACED)
        status = self.eval_value(STATUS)
        url = self.eval_value(URL)
        if placed != 1:
            raise RuntimeError(f"{op} verify: __placed {placed} != 1")
        if not isinstance(status, str) or not status.startswith("placed:"):
            raise RuntimeError(f"{op} verify: status {status!r} has no 'placed:'")
        if not url.startswith(self.base):
            raise RuntimeError(f"{op} verify: navigation happened: {url}")

    def op_click_submit(self, rep: int):
        self.setup(self.PLACE_RESET)
        ms = self.click_place("click-submit")
        self.check_placed("click-submit")
        return ms, 1, ""

    def op_click_after_read(self, rep: int):
        # An agent's usual path: read the page, then act on it. The reset
        # comes first, so the page read is the page clicked; then the
        # tool's own snapshot (the snapshot op's call and checks, untimed)
        # and a model turn's rest; the click is click-submit's.
        self.setup(self.PLACE_RESET)
        self.snapshot_call("setup")
        self.rest(SETUP_REST_S)
        ms = self.click_place("click-after-read", self.last_snap)
        self.check_placed("click-after-read")
        return ms, 1, ""

    # click-other's starting state every rep: the status and the counter
    # cleared (untimed).
    OTHER_RESET = "document.getElementById('status').textContent=''; window.__acts=0"

    def check_other(self, step: str, button: str):
        """Untimed: the handler saw one click since the reset, on button."""
        got = str(self.eval_value(OTHER_STATE))
        want = f"{button}: done|1|/page_d.html"
        if got != want:
            raise RuntimeError(f"click-other {step}: page state {got!r} != {want!r}")

    def op_click_other(self, rep: int):
        # Two buttons in turn, a read between them: the timed click's target
        # is never the last one's.
        if not self._page_d:
            self.goto_setup(f"{self.base}/page_d.html")
            self._page_d = True
        self.setup(self.OTHER_RESET)
        self.click_id("share", "setup")
        self.check_other("setup", "share")
        self.setup(self.OTHER_RESET)
        self.snapshot_call("setup")
        self.rest(SETUP_REST_S)
        ms = self.click_id("save", "click-other", self.last_snap)
        self.check_other("verify", "save")
        return ms, 1, ""

    def goto_setup(self, url: str):
        """Untimed navigation (setup), each tool's own goto, then a rest."""
        if self.library:
            self.library_call("goto", url=url, phase="setup")
        elif self.name == "nv":
            exe = self.args.navigera or os.environ["NAVIGERA"]
            self.cli([exe, "--session", self.session, "goto", url], dict(os.environ), "setup")
        elif self.name == "ab":
            exe = os.environ.get("AGENT_BROWSER", "agent-browser")
            self.cli([exe, "--session", self.session, "open", url], dict(os.environ), "setup")
        elif self.name == "pw":
            exe = os.environ.get("PLAYWRIGHT_CLI", "playwright-cli")
            self.cli([exe, f"-s={self.session}", "goto", url], dict(os.environ), "setup",
                     cwd=self.cwd)
        elif self.name == "pwmcp":
            self._mcp_call("browser_navigate", {"url": url}, "setup")
        elif self.name == "cdmcp":
            self._cd_goto(url, "setup")
        else:  # bu
            self._bu_exec(f'goto_url("{url}")\nwait_for_load()\n', "setup")
        self._large_warm = self._page_d = False
        self.rest(LOAD_REST_S)

    def click_more(self, op: str) -> float:
        # browser-use's AX tree is the large page's here, part of its click.
        return self.click_id("more", op)

    def check_large(self, op: str, marked_status: str):
        """Untimed: page_c is the page, whole (elements, open shadow roots),
        and #status/#more's row read as one click from a reset left them."""
        row = self.expected["mark_row_c"]
        got = str(self.eval_value(LARGE_STATE.replace("{row}", row)))
        want = "|".join([self.expected["title_c"], str(self.expected["elements_c"]),
                         str(self.expected["shadow_roots_c"]), marked_status,
                         "true", "/page_c.html"])
        if got != want:
            raise RuntimeError(f"{op} verify: page state {got!r} != {want!r}")

    def op_click_large(self, rep: int):
        # A later click on the large page: the first rep loads page_c and
        # clicks #more once (untimed), so every timed rep is a click after
        # the first one in the document, the same for every tool.
        row = self.expected["mark_row_c"]
        if not self._large_warm:
            self.goto_setup(f"{self.base}/page_c.html")
            self.click_more("setup")
            self.check_large("click-large", self.expected["status_after_more"])
            self._large_warm = True
        # Same starting state every rep (untimed): status cleared, counter
        # 0, the row unmarked, so the click changes the page each time.
        self.setup("document.getElementById('status').textContent=''; window.__more=0; "
                   f"document.getElementById('{row}').classList.remove('on')")
        ms = self.click_more("click-large")
        got = str(self.eval_value(LARGE_AFTER.replace("{row}", row)))
        want = f"{self.expected['status_after_more']}|true|/page_c.html"
        if got != want:
            raise RuntimeError(f"click-large verify: {got!r} != {want!r}")
        return ms, 1, ""

    def op_click_large_first(self, rep: int):
        # The first click in a freshly loaded page_c: what an agent's click
        # right after a goto costs, per-document warm-up included.
        self.goto_setup(f"{self.base}/page_c.html")
        ms = self.click_more("click-large-first")
        self.check_large("click-large-first", self.expected["status_after_more"])
        return ms, 1, ""

    def op_read_text(self, rep: int):
        # The timed call's own output IS the value, in each tool's default mode.
        if self.library:
            ms, value = self.library_call("eval", expr=HEADING, phase="timed")
        elif self.name == "nv":
            exe = self.args.navigera or os.environ["NAVIGERA"]
            ms, out = self.cli([exe, "--session", self.session, "eval", HEADING],
                               dict(os.environ), "read-text")
            value = parse_scalar(out)
        elif self.name == "ab":
            exe = os.environ.get("AGENT_BROWSER", "agent-browser")
            ms, out = self.cli([exe, "--session", self.session,
                                "eval", HEADING], dict(os.environ), "read-text")
            value = parse_scalar(out)
        elif self.name == "pw":
            exe = os.environ.get("PLAYWRIGHT_CLI", "playwright-cli")
            ms, out = self.cli([exe, f"-s={self.session}", "eval", HEADING],
                               dict(os.environ), "read-text", cwd=self.cwd)
            value = parse_pw_result(out)
        elif self.name in ("pwmcp", "cdmcp"):
            t0 = time.perf_counter()
            value = self._mcp_eval(HEADING, "read-text")
            ms = (time.perf_counter() - t0) * 1000
        else:  # bu
            ms, out = self._bu_exec(
                'print(js("document.querySelector(\'h1\').textContent"))\n', "read-text")
            value = out.strip().splitlines()[-1] if out.strip() else ""
        if value != self.expected["heading_a"]:
            raise RuntimeError(f"read-text verify: {value!r} != {self.expected['heading_a']!r}")
        return ms, 1, ""

    def op_snapshot(self, rep: int):
        # A read of the page after it changed, as an agent reads after an
        # action: the status line, which the page's own handlers write, is
        # this rep's own (untimed, then the reset's rest). Without it every
        # rep after the first read the page the one before had read, which
        # a tool that keeps its last read prints again: snapshot-again's
        # case, not this one.
        self.setup(f"document.getElementById('status').textContent='read {self.rep_index}'")
        return self.snapshot_call("snapshot")

    def op_snapshot_first(self, rep: int):
        # The first snapshot of a freshly loaded page_a: an agent's goto
        # then snapshot. The goto and its rest are untimed; the snapshot is
        # the snapshot op's call, checked the same way. Each rep's URL is
        # its own, so the page read is never the one the last read read
        # (the document's URL is part of what a read returns): a reload of
        # the same URL would let a tool that keeps its last read print it
        # again, a re-read that snapshot-again times.
        query = f"?first={self.rep_index}"
        self.goto_setup(f"{self.base}/page_a.html{query}")
        ms, calls, detail = self.snapshot_call("snapshot-first")
        # Untimed: the document read is a new one (no mark from an earlier
        # rep) at this rep's URL, then the mark is set.
        new = str(self.eval_value(SNAP_FIRST_STATE))
        if new != f"1|{query}":
            raise RuntimeError(f"snapshot-first verify: new document at {query} {new!r} != '1|{query}'")
        return ms, calls, detail

    def op_snapshot_again(self, rep: int):
        # An agent's second look at a page it has not acted on yet: goto,
        # snapshot, a model turn, snapshot. The goto, the first snapshot
        # (the same call, untimed) and the rest are setup; the second
        # snapshot is the snapshot op's call, checked the same way.
        self.goto_setup(f"{self.base}/page_a.html")
        self.snapshot_call("setup")
        self.rest(SETUP_REST_S)
        ms, calls, detail = self.snapshot_call("snapshot-again")
        # Untimed, after both reads: the document read is a new one.
        new = str(self.eval_value(SNAP_AGAIN_STATE))
        if new != "1":
            raise RuntimeError(f"snapshot-again verify: new document {new!r} != '1'")
        return ms, calls, detail

    def snapshot_call(self, op: str):
        """One snapshot, each tool's default output; timed when op is."""
        if self.library:
            ms, out = self.library_call("snapshot", **({} if op in OPS else {"phase": op}))
            nbytes = len(out.encode())
        elif self.name == "nv":
            exe = self.args.navigera or os.environ["NAVIGERA"]
            # Default (compact) output: what an agent reads.
            snap_env = {k: v for k, v in os.environ.items() if k != "NAVIGERA_OUTPUT"}
            ms, out = self.cli([exe, "--session", self.session, "ax"],
                               snap_env, op)
            nbytes = len(out.encode())
        elif self.name == "ab":
            exe = os.environ.get("AGENT_BROWSER", "agent-browser")
            ms, out = self.cli([exe, "--session", self.session, "snapshot"],
                               dict(os.environ), op)
            nbytes = len(out.encode())
        elif self.name == "pw":
            exe = os.environ.get("PLAYWRIGHT_CLI", "playwright-cli")
            ms, out = self.cli([exe, f"-s={self.session}", "snapshot"],
                               dict(os.environ), op, cwd=self.cwd)
            nbytes = len(out.encode())
        elif self.name in ("pwmcp", "cdmcp"):
            t0 = time.perf_counter()
            text = self._mcp_snapshot_text(op)
            ms = (time.perf_counter() - t0) * 1000
            nbytes = len(text.encode())
        else:  # bu: no built-in snapshot; the documented raw cdp() route.
            ms, out = self._bu_exec(
                'nodes = cdp("Accessibility.getFullAXTree")["nodes"]\n'
                'def _nm(n):\n    v = n.get("name")\n    return v.get("value") if isinstance(v, dict) else v\n'
                'def _rl(n):\n    v = n.get("role")\n    return v.get("value") if isinstance(v, dict) else v\n'
                'print("\\n".join(f"{_rl(n)} {_nm(n) or \'\'}" for n in nodes))\n',
                op)
            nbytes = len(out.encode())
        if nbytes < 100:
            raise RuntimeError(f"snapshot verify: only {nbytes} bytes")
        # a size check is not a content check. The snapshot
        # must name the page's known heading and the Search button. For the
        # MCP tools the text is the snapshot text; for the rest it is the
        # timed call's output.
        snap_text = text if self.name in ("pwmcp", "cdmcp") else out
        # The MCP tools click by a ref from the snapshot an agent read.
        self.last_snap = snap_text if self.name in ("pwmcp", "cdmcp") else None
        if self.name == "vibiumff":
            # Inspect the library's actual AX data, never replace absent names
            # with DOM text to manufacture an equivalent-looking snapshot.
            tree = json.loads(snap_text)
            def nodes(node):
                yield node
                for child in node.get("children", []):
                    yield from nodes(child)
            entries = list(nodes(tree))
            if not any(n.get("role") == "heading" and n.get("name") == "Search results"
                       for n in entries):
                raise RuntimeError("snapshot: heading 'Search results' not present")
            if not any(n.get("role") == "button" and n.get("name") == "Search" for n in entries):
                raise RuntimeError("snapshot: button 'Search' not present")
        else:
            assert_snapshot_known_elements(snap_text)
        return ms, 1, f"{nbytes} bytes"

    def take_screenshot(self, shot: Path) -> tuple[float, Path]:
        """One timed capture of the viewport; returns (ms, where the PNG is)."""
        if self.library:
            ms, _ = self.library_call("screenshot", path=str(shot.resolve()))
        elif self.name == "nv":
            exe = self.args.navigera or os.environ["NAVIGERA"]
            ms, out = self.cli([exe, "--session", self.session, "screenshot",
                                "--path", str(shot)], dict(os.environ), "screenshot")
        elif self.name == "ab":
            exe = os.environ.get("AGENT_BROWSER", "agent-browser")
            ms, out = self.cli([exe, "--session", self.session,
                                "screenshot", str(shot)], dict(os.environ), "screenshot")
        elif self.name == "pw":
            exe = os.environ.get("PLAYWRIGHT_CLI", "playwright-cli")
            # playwright-cli writes the shot into its own outputDir (cwd).
            ms, out = self.cli([exe, f"-s={self.session}", "screenshot",
                                f"--filename={shot.name}"], dict(os.environ),
                               "screenshot", cwd=self.cwd)
            shot = Path(self.cwd) / shot.name
        elif self.name in ("pwmcp", "cdmcp"):
            assert self.mcp
            t0 = time.perf_counter()
            if self.name == "pwmcp":
                self._mcp_call("browser_take_screenshot", {"filename": shot.name}, "screenshot")
                shot = Path(self.cwd) / shot.name
            else:
                self._cd_call("take_screenshot", {"filePath": str(shot.resolve())}, "screenshot")
            ms = (time.perf_counter() - t0) * 1000
        else:  # bu
            ms, out = self._bu_exec(
                f'print(capture_screenshot("{shot}"))\n', "screenshot")
        return ms, shot

    def live_viewport(self) -> tuple[int, int, float]:
        """The session's viewport in CSS pixels and its devicePixelRatio (untimed)."""
        viewport = self.eval_value(VIEWPORT)
        m = re.fullmatch(r"(\d+)x(\d+)@([0-9.]+)", str(viewport).strip())
        if not m:
            raise RuntimeError(f"screenshot verify: unreadable viewport {viewport!r}")
        return int(m.group(1)), int(m.group(2)), float(m.group(3))

    def check_shot(self, shot: Path, want: tuple[int, int] | None = None) -> str:
        """Decode the PNG and assert it is the live viewport times devicePixelRatio.

        Existence and nonzero size are not a content check. The live
        viewport is the expected size for the session that took the shot:
        the tools' defaults differ (bench run 45739217756 on CI: navigera
        1440x813, agent-browser 1280x633, playwright-cli and Playwright MCP
        1280x720, Chrome DevTools MCP 1905x2053, browser-use 780x437 or
        780x493). With `want`, that viewport must also be exactly `want`.
        """
        if not shot.exists() or shot.stat().st_size == 0:
            raise RuntimeError(f"screenshot verify: {shot} missing or empty")
        vw, vh, dpr = self.live_viewport()
        if want and (vw, vh) != want:
            raise RuntimeError(f"screenshot verify: the viewport was {vw}x{vh} at the "
                               f"capture, expected {want[0]}x{want[1]}")
        ew, eh = round(vw * dpr), round(vh * dpr)
        w, h = check_screenshot_png(shot, ew, eh)
        nbytes = shot.stat().st_size
        self.shot_info = {"png": f"{w}x{h}", "viewport": f"{vw}x{vh}", "dpr": dpr,
                          "bytes": nbytes}
        return f"{nbytes} bytes, {w}x{h} == viewport {vw}x{vh} x dpr {dpr:g}"

    def resize(self, width: int | None, height: int | None):
        """Untimed setup: the tool's own resize command; None, None undoes it.

        Each tool's documented command for the viewport: navigera `set
        viewport` (`off` clears it), agent-browser `set viewport`,
        playwright-cli `resize`, Playwright MCP `browser_resize`, Chrome
        DevTools MCP `resize_page`, the Firefox libraries' viewport setters.
        browser-use has no viewport helper; its documented route for what
        has none is raw `cdp()`, here Emulation.setDeviceMetricsOverride
        (cleared to undo). The tools without a clear command are undone
        by resizing back to the size read before.
        """
        undo = width is None
        if undo and self.name not in ("nv", "bu"):
            width, height = self._before_resize
        size = [str(width), str(height)]
        if self.library:
            self.library_call("resize", width=width, height=height, phase="setup")
        elif self.name == "nv":
            exe = self.args.navigera or os.environ["NAVIGERA"]
            self.cli([exe, "--session", self.session, "set", "viewport",
                      *(["off"] if undo else size)], dict(os.environ), "setup")
        elif self.name == "ab":
            exe = os.environ.get("AGENT_BROWSER", "agent-browser")
            self.cli([exe, "--session", self.session, "set", "viewport", *size],
                     dict(os.environ), "setup")
        elif self.name == "pw":
            exe = os.environ.get("PLAYWRIGHT_CLI", "playwright-cli")
            self.cli([exe, f"-s={self.session}", "resize", *size], dict(os.environ),
                     "setup", cwd=self.cwd)
        elif self.name == "pwmcp":
            self._mcp_call("browser_resize", {"width": width, "height": height}, "setup")
        elif self.name == "cdmcp":
            self._cd_call("resize_page", {"width": width, "height": height}, "setup")
        elif undo:  # bu
            self._bu_exec('cdp("Emulation.clearDeviceMetricsOverride")\n', "setup")
        else:
            self._bu_exec(f'cdp("Emulation.setDeviceMetricsOverride", width={width}, '
                          f'height={height}, deviceScaleFactor=0, mobile=False)\n', "setup")

    def bu_settled_viewport(self) -> tuple[int, int, float]:
        """browser-use's viewport once its tab has taken its own size (untimed).

        new_tab opens a background tab, and its innerHeight can read a size
        the tab no longer has, on the same 780x580 window: on CI 780x437
        until the first resize and 780x493 after it, so a round's first rep
        failed the undo check (bench 45741832137, 45744792761); locally
        780x380 until a capture that takes 10 s, 780x437 after it. A hidden
        tab paints no frame unless it is captured, so a read can also lag a
        resize until the next capture. So the read before the resize comes
        after one set, capture and clear, the calls the rep makes, then
        captures until two reads a frame apart agree.
        """
        first = self.live_viewport()
        shot = self.out_dir / f"ops-settle-{self.tag}.png"
        self.resize(*SHOT_720)
        self._bu_exec(f'capture_screenshot("{shot}")\n', "setup")
        self.resize(None, None)
        prev = None
        for _ in range(BU_SETTLE_READS):
            self._bu_exec(f'capture_screenshot("{shot}")\n', "setup")
            cur = self.live_viewport()
            if cur == prev:
                break
            prev = cur
        else:
            raise RuntimeError(f"screenshot-720: browser-use's viewport did not settle in "
                               f"{BU_SETTLE_READS} captures (last read {prev[0]}x{prev[1]})")
        # A clear that leaves the override on is the undo failure the rep
        # checks for; it must not become the rep's starting point.
        if cur[:2] == SHOT_720 != first[:2]:
            raise RuntimeError(f"screenshot-720 undo: the viewport is {SHOT_720[0]}x{SHOT_720[1]} "
                               f"after the clear, it was {first[0]}x{first[1]} before the resize")
        # What the read was before the settle, and what it settled to.
        self.settle_info = f"{first[0]}x{first[1]}->{cur[0]}x{cur[1]}"
        return cur

    def op_screenshot(self, rep: int):
        ms, shot = self.take_screenshot(self.out_dir / f"ops-shot-{self.tag}-r{rep}.png")
        return ms, 1, self.check_shot(shot)

    def op_screenshot_720(self, rep: int):
        # The same capture at one viewport for every tool: the default
        # screenshot row compares different pixel counts (1440x813 against
        # 1280x633 against 1905x2053). The resize and its undo are untimed.
        vw, vh, _ = self.bu_settled_viewport() if self.name == "bu" else self.live_viewport()
        self._before_resize = (vw, vh)
        self.resize(*SHOT_720)
        try:
            # The resize relayouts the page; it rests first, as after a reset.
            self.rest(SETUP_REST_S)
            ms, shot = self.take_screenshot(
                self.out_dir / f"ops-shot720-{self.tag}-r{rep}.png")
            detail = self.check_shot(shot, SHOT_720)
        finally:
            self.resize(None, None)
        # Undone means back where the rep started, for the ops after it.
        after = self.live_viewport()[:2]
        if after != (vw, vh):
            raise RuntimeError(f"screenshot-720 undo: the viewport is {after[0]}x{after[1]}, "
                               f"it was {vw}x{vh} before the resize")
        return ms, 1, detail

    def op_form_batch(self, rep: int):
        # Same starting state every rep: clear the status + counter (untimed).
        self.setup("document.getElementById('status').textContent=''; window.__placed=0")
        if self.library:
            ms, _ = self.library_call("form-batch")
            calls = 4
        elif self.name == "nv":
            exe = self.args.navigera or os.environ["NAVIGERA"]
            lines = "\n".join([
                "fill --selector #cust --value ada",
                "fill --selector #qty --value 2",
                "click --selector #place",
                'eval "(() => document.getElementById(\'status\').textContent)()"',
            ]) + "\n"
            # Compact (default) output: a failed step exits nonzero, which
            # run() raises on; the status is verified untimed below.
            ms, _ = self.cli([exe, "--session", self.session, "batch", "-"],
                             dict(os.environ), "form-batch", stdin=lines)
            calls = 1
        elif self.name == "ab":
            exe = os.environ.get("AGENT_BROWSER", "agent-browser")
            # NOTE: batch splits each command string into tokens and strips
            # quotes, so an eval with a quoted string breaks inside batch
            # (getElementById('status') becomes getElementById(status) ->
            # null). The 4th step therefore reads the status with the tool's
            # own `get text` command, which takes no quotes.
            ms, out = self.cli(
                [exe, "--session", self.session, "batch", "--bail",
                 "fill #cust ada", "fill #qty 2", "click #place",
                 "get text #status"],
                dict(os.environ), "form-batch")
            if "\u2717" in out:
                raise RuntimeError(f"agent-browser batch step failed: {out[-500:]}")
            calls = 1
        else:
            # No batch command: the same 4 steps as 4 calls; the cell times
            # the whole form, and records the call count.
            total = 0.0
            if self.name == "pw":
                exe = os.environ.get("PLAYWRIGHT_CLI", "playwright-cli")
                for argv in ([exe, f"-s={self.session}", "fill", "#cust", "ada"],
                            [exe, f"-s={self.session}", "fill", "#qty", "2"],
                            [exe, f"-s={self.session}", "click", "#place"]):
                    m, _ = self.cli(argv, dict(os.environ), "form-batch", cwd=self.cwd)
                    total += m
                m, out = self.cli([exe, f"-s={self.session}", "eval", STATUS],
                                  dict(os.environ), "form-batch", cwd=self.cwd)
                total += m
            elif self.name in ("pwmcp", "cdmcp"):
                total += self._mcp_fill("cust", "ada", "form-batch")
                total += self._mcp_fill("qty", "2", "form-batch")
                total += self._mcp_click("place", "form-batch")
                t0 = time.perf_counter()
                self._mcp_eval(STATUS, "form-batch")
                total += (time.perf_counter() - t0) * 1000
            else:  # bu: one exec block = the batch, by the tool's own model
                # The 4th step prints the status, like the other tools' timed
                # status eval; it is not checked here — the shared untimed
                # verification below does the checking, like every other tool.
                total, _ = self._bu_exec(
                    'fill_input("#cust", "ada")\nfill_input("#qty", "2")\n'
                    + BU_CLICK + 'click_named("Place order")\n'
                    'print(js("document.getElementById(\'status\').textContent"))\n',
                    "form-batch")
            # Four calls for pw/MCP; one exec block for bu.
            ms, calls = total, 1 if self.name == "bu" else 4
        status = self.eval_value(STATUS)
        if status != self.expected["status_after_batch"]:
            raise RuntimeError(
                f"form-batch verify: status {status!r} != {self.expected['status_after_batch']!r}")
        return ms, calls, ""

    OP_METHODS = {
        "goto": op_goto, "fill": op_fill, "click": op_click,
        "click-first": op_click_first, "snapshot-first": op_snapshot_first,
        "snapshot-again": op_snapshot_again, "click-after-read": op_click_after_read,
        "click-other": op_click_other,
        "click-submit": op_click_submit, "click-large": op_click_large,
        "click-large-first": op_click_large_first, "read-text": op_read_text,
        "snapshot": op_snapshot, "screenshot": op_screenshot,
        "screenshot-720": op_screenshot_720, "form-batch": op_form_batch,
        "goto-later": op_goto_later,
    }

    def run_op(self, op: str, reps: int, seed: int = 0, rep_offset: int = 0) -> dict:
        if (self.library and op in ("snapshot", "snapshot-first", "snapshot-again",
                                    "click-after-read", "click-other")
                and self.name in ("ppff", "wdioff")):
            reason = ("Puppeteer BiDi has no accessibility snapshot API" if self.name == "ppff"
                      else "WebdriverIO has no Firefox accessibility snapshot API")
            if op in ("click-after-read", "click-other"):
                reason += ", so no read before the click"
            return {"runs_ms": [], "median_ms": None, "calls": 0, "ok": False,
                    "not_run": reason}
        method = self.OP_METHODS[op]
        runs: list[float] = []
        errors: list[str] = []
        calls = 1
        extra: dict = {}
        pngs: list[str] = []
        dprs: list[float] = []
        # One PNG file size per passing rep, in rep order: a tool can trade
        # bytes for capture time, so the time alone is half the trade.
        png_bytes: list[int] = []
        settled: list[str] = []
        # This round's reps are reps rep_offset.. of the cell.
        offsets = rest_offsets(seed, REST_AS.get(op, op), rep_offset + reps)[rep_offset:]
        for rep in range(reps):
            self.shot_info = {}
            self.settle_info = ""
            self.jitter_s = offsets[rep]
            self.rep_index = rep_offset + rep
            if op not in OWN_REST_OPS:
                # No rest of its own before the timed call: the offset alone.
                time.sleep(self.jitter_s)
            try:
                ms, calls, detail = method(self, rep)
                runs.append(ms)
                if detail:
                    extra["detail"] = detail
                if self.shot_info:
                    if self.shot_info["png"] not in pngs:
                        pngs.append(self.shot_info["png"])
                    if self.shot_info["dpr"] not in dprs:
                        dprs.append(self.shot_info["dpr"])
                    extra["viewport"] = self.shot_info["viewport"]
                    png_bytes.append(self.shot_info["bytes"])
                if self.settle_info and self.settle_info not in settled:
                    settled.append(self.settle_info)
            except Exception as e:
                errors.append(f"rep {rep}: {' '.join(str(e).split())[:300]}")
                print(f"  [ops] {self.name} {op} rep {rep + 1}/{reps}: FAILED ({e})",
                      flush=True)
        if op in AWAY_OPS:
            # The ops after it run on page_a. Not back there, this op's
            # cell is failed and main ends the round: their reps could not
            # pass.
            try:
                self.goto_setup(f"{self.base}/page_a.html")
                title = self.eval_value(TITLE)
                if title != self.expected["title_a"]:
                    raise RuntimeError(f"title {title!r} != {self.expected['title_a']!r}")
            except Exception as e:
                self.lost_page = f"{op}: not back on page_a: {' '.join(str(e).split())[:300]}"
                errors.append(self.lost_page)
        ok = len(runs) == reps and not errors
        print(f"  [ops] {self.name} {op}: "
              + (f"median {median(runs):.1f} ms over {len(runs)} reps, {calls} call(s)"
                 if runs else "no passing reps"), flush=True)
        self.jitter_s = 0.0
        return {"runs_ms": [round(x, 2) for x in runs],
                "median_ms": round(median(runs), 2) if runs else None,
                "calls": calls, "ok": ok,
                "rest_offsets_ms": [round(x * 1000, 3) for x in offsets],
                **({"errors": errors} if errors else {}),
                **({"png": pngs, "dpr": dprs, "png_bytes": png_bytes} if pngs else {}),
                **({"settled": settled} if settled else {}),
                **extra}


def first_textbox_ref(snapshot: str) -> str:
    """Ref of the first textbox in a Playwright MCP snapshot (#q: no name)."""
    for line in snapshot.splitlines():
        m = re.search(r'- textbox(?: "([^"]*)")? \[ref=([^\]]+)\]', line)
        if m and m.group(1) is None:
            return m.group(2)
    raise RuntimeError("no unnamed textbox (#q) in snapshot")


def first_textbox_uid(snapshot: str) -> str:
    """Uid of the first textbox line in a chrome-devtools-mcp snapshot (#q)."""
    for line in snapshot.splitlines():
        if re.search(r"textbox", line):
            m = re.search(r"uid=(\S+)", line)
            if m:
                return m.group(1)
    raise RuntimeError("no textbox uid (#q) in snapshot")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--tool", choices=["nv", "ab", "pw", "pwmcp", "cdmcp", "bu",
                                            "pwff-node", "pwff-bun", "ppff", "wdioff", "vibiumff"],
                    required=True)
    ap.add_argument("--reps", type=int, default=10)
    ap.add_argument("--ops", default="",
                    help="run only these ops, comma-separated, in the round's own order (default: all)")
    ap.add_argument("--out", required=True)
    ap.add_argument("--session", default=f"ops-{os.getpid()}")
    ap.add_argument("--tag", default="",
                    help="transcript/screenshot tag; defaults to --tool. The "
                         "ladder passes a per-label slug so two tools sharing "
                         "a --tool code (navigera vs its baseline) do not "
                         "overwrite each other's transcript in one round dir.")
    ap.add_argument("--navigera", default="")
    ap.add_argument("--engine", choices=["chrome", "firefox"], default="chrome")
    ap.add_argument("--firefox", default="",
                    help="--engine firefox: the Firefox binary (default NAVIGERA_FIREFOX)")
    ap.add_argument("--chrome", default="")
    ap.add_argument("--browser-use", default="")
    ap.add_argument("--own-browser", action="store_true")
    ap.add_argument("--rest-seed", type=int, default=0,
                    help="seed of the rests' frame offsets; the same for every tool in a run")
    ap.add_argument("--rep-offset", type=int, default=0,
                    help="index of this round's first rep in the cell (round 2: 5)")
    args = ap.parse_args()
    ops = {x for x in args.ops.split(",") if x} or set(OPS)
    if ops - set(OPS):
        ap.error(f"--ops: no op named {', '.join(sorted(ops - set(OPS)))}; the ops are {', '.join(OPS)}")

    base = os.environ["LADDER_BASE"]
    out_dir = Path(args.out)
    out_dir.mkdir(parents=True, exist_ok=True)
    with open(FIXTURES / "expected.json", encoding="utf-8") as f:
        expected = json.load(f)

    preflight(base, expected)
    tool = Tool(args, base, expected, out_dir)
    results: dict[str, dict] = {}
    error: str | None = None
    try:
        tool.start()
        for op in (o for o in OPS if o in ops):
            results[op] = tool.run_op(op, args.reps, args.rest_seed, args.rep_offset)
            if tool.lost_page:
                raise RuntimeError(tool.lost_page)
    except Exception as e:
        error = " ".join(str(e).split())
        print(f"[ops] {args.tool}: ABORTED: {error}", flush=True)
    finally:
        tool.close()
    doc = {"tool": args.tool, "tag": tool.tag, "reps": args.reps, "ops": results,
           "rest_seed": args.rest_seed, "rep_offset": args.rep_offset,
           "calls": tool.calls, "browser_info": tool.browser_info, **({"error": error} if error else {})}
    (out_dir / f"ops-{tool.tag}.json").write_text(json.dumps(doc, indent=2) + "\n",
                                                encoding="utf-8")
    print(json.dumps({"tool": args.tool, "reps": args.reps,
                      "ops": {op: {"median_ms": r.get("median_ms"), "calls": r["calls"],
                                   "ok": r["ok"]} for op, r in results.items()},
                      **({"error": error} if error else {})}))
    return 0 if not error else 1


if __name__ == "__main__":
    sys.exit(main())
