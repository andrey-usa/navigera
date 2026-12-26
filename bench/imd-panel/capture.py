#!/usr/bin/env python3
"""No-model capture of the IMD panel with navigera + Chrome headless shell.

Per page: goto, default `ax`, `ax --limit 100000` (truncation diagnostic),
viewport screenshot, page metrics, star-rating DOM probe, and verbatim
field-presence of the published answer key in each ax variant.
Writes capture/ artifacts and capture-results.json next to this file.
"""
import json, math, os, struct, subprocess, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from panel import PAGES

try:
    import tiktoken
    ENC = tiktoken.get_encoding("o200k_base")
    def tokens(s): return len(ENC.encode(s))
except Exception:
    def tokens(s): return None

ROOT = os.path.dirname(os.path.abspath(__file__))
CAP = os.path.join(ROOT, "capture")
SESS = "imdbench"
NAV = os.environ.get("NAVIGERA_BIN", "navigera")

def nav(*args, timeout=120):
    t0 = time.perf_counter()
    p = subprocess.run([NAV, "-s", SESS, *args], capture_output=True, text=True, timeout=timeout)
    return p, round((time.perf_counter() - t0) * 1000)

def png_size(path):
    with open(path, "rb") as f:
        head = f.read(24)
    return struct.unpack(">II", head[16:24])

def main():
    os.makedirs(CAP, exist_ok=True)
    ver = subprocess.run([NAV, "--version"], capture_output=True, text=True).stdout.strip()
    print("navigera:", ver, "CHROME_BIN:", os.environ.get("CHROME_BIN", ""), flush=True)
    p, _ = nav("start")
    print("start", p.returncode, p.stdout.strip()[:200], p.stderr.strip()[:200], flush=True)
    results = []
    try:
        p, _ = nav("eval", "JSON.stringify({w:innerWidth,h:innerHeight,dpr:devicePixelRatio,ua:navigator.userAgent})")
        viewport = p.stdout.strip()
        print("viewport", viewport, flush=True)
        for page in PAGES:
            name, url, records = page["name"], page["url"], page["records"]
            row = {"page": name, "url": url, "records": records, "navigera": ver, "viewport": viewport}
            p, ms = nav("goto", url)
            row["goto_ms"], row["goto_rc"] = ms, p.returncode
            row["goto_out"] = p.stdout.strip()[:300]
            if p.returncode != 0:
                row["goto_err"] = p.stderr.strip()[:500]
            for label, args in [("ax", ["ax"]), ("ax_full", ["ax", "--limit", "100000"])]:
                p, ms = nav(*args)
                text = p.stdout
                open(os.path.join(CAP, f"{name}.{label}.txt"), "w").write(text)
                row[f"{label}_ms"] = ms
                row[f"{label}_rc"] = p.returncode
                row[f"{label}_bytes"] = len(text.encode())
                row[f"{label}_lines"] = text.count("\n")
                row[f"{label}_tokens_o200k"] = tokens(text)
                row[f"{label}_refs"] = text.count("[ref=")
                row[f"field_in_{label}"] = [[f in text for f in rec] for rec in records]
                if p.stderr.strip():
                    row[f"{label}_err"] = p.stderr.strip()[:500]
            shot = os.path.join(CAP, f"{name}.png")
            p, ms = nav("screenshot", "--path", shot)
            row["shot_ms"], row["shot_rc"] = ms, p.returncode
            if os.path.exists(shot):
                w, h = png_size(shot)
                row["shot_w"], row["shot_h"] = w, h
                row["shot_bytes"] = os.path.getsize(shot)
                row["shot_visual_units_28px"] = math.ceil(w / 28) * math.ceil(h / 28)
            js = ("JSON.stringify({scrollH:document.documentElement.scrollHeight,"
                  "innerH:innerHeight,innerW:innerWidth,title:document.title,"
                  "stars:[...document.querySelectorAll('.star-rating')].slice(0,3)"
                  ".map(e=>({cls:e.className,aria:e.getAttribute('aria-label'),"
                  "role:e.getAttribute('role'),text:e.textContent.trim()}))})")
            p, _ = nav("eval", js)
            row["metrics_raw"] = p.stdout.strip()[:1500]
            results.append(row)
            print(name, "goto", row["goto_rc"], row["goto_ms"], "ms",
                  "ax", row["ax_bytes"], "B", row["ax_tokens_o200k"], "tok", row["ax_lines"], "lines",
                  "ax_full", row["ax_full_tokens_o200k"], "tok",
                  "shot", row.get("shot_w"), "x", row.get("shot_h"), row.get("shot_bytes"), "B",
                  "fields_ax", row["field_in_ax"], "fields_full", row["field_in_ax_full"], flush=True)
            time.sleep(1.0)
    finally:
        p, _ = nav("quit")
        print("quit", p.returncode, p.stdout.strip()[:200], flush=True)
    json.dump(results, open(os.path.join(ROOT, "capture-results.json"), "w"), indent=1, ensure_ascii=False)
    print("TOTAL ax tokens", sum(r["ax_tokens_o200k"] or 0 for r in results),
          "ax_full tokens", sum(r["ax_full_tokens_o200k"] or 0 for r in results),
          "screenshot units 1 frame/page", sum(r.get("shot_visual_units_28px", 0) for r in results))

if __name__ == "__main__":
    main()
