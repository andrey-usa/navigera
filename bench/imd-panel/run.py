#!/usr/bin/env python3
"""Model arms for the IMD panel: navigera ax snapshot vs navigera screenshot.

Reader: DeepSeek-V4.1-Flash-1214 via DeepInfra (OpenAI-compatible),
serialized calls, cumulative spend cap enforced between calls.
- ax arm: one call per page, prompt + default `ax` output.
- screenshot arm: per page, up to MAX_FRAMES viewport screenshots; the
  model may answer {"action":"scroll_down"} instead of records, which
  scrolls 0.9 viewport and sends the next frame (prior frames not resent).
Scoring against the published key: a record counts only if every field
matches (trim/collapse whitespace, numeric equality where both numeric).
Usage and cost come from the API response usage block.
"""
import base64, json, os, re, subprocess, sys, time, unicodedata, urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from panel import PAGES

ROOT = os.path.dirname(os.path.abspath(__file__))
NAV = os.environ.get("NAVIGERA_BIN", "navigera")
MODEL = os.environ.get("MODEL", "deepseek-ai/DeepSeek-V4.1-Flash-1214")
API = "https://api.deepinfra.com/v1/openai/chat/completions"
KEY = os.environ["DEEPINFRA_API_KEY"]
REPS = int(os.environ.get("REPS", "2"))
MAX_SPEND = float(os.environ.get("MAX_SPEND", "0.25"))
MAX_FRAMES = int(os.environ.get("MAX_FRAMES", "4"))
PRICE_IN, PRICE_OUT, PRICE_CACHED = 0.098, 0.294, 0.0029  # USD per 1M, DeepInfra list 2026-12-25

spent = 0.0
calls = []

def nav(sess, *args, timeout=120):
    t0 = time.perf_counter()
    p = subprocess.run([NAV, "-s", sess, *args], capture_output=True, text=True, timeout=timeout)
    return p, round((time.perf_counter() - t0) * 1000)

def prompt_for(page, arm, frame_no=1):
    fields = ", ".join(f'"{f}"' for f in page["fields"])
    base = (
        f"Extract {page['task']} from this web page.\n"
        f"Return ONLY a JSON array of {len(page['records'])} record(s), each an array of "
        f"{len(page['fields'])} values in this order: [{fields}].\n"
        "Copy values exactly as shown (preserve ellipses, capitalization, punctuation). "
        "Prices and counts as plain numbers without currency symbols or commas. "
        "Use null for a value you cannot see. Do not guess.\n"
    )
    if arm == "screenshot":
        base += (
            f"This is screenshot frame {frame_no} of at most {MAX_FRAMES} for this page. "
            "If the records you need are not visible in this frame and more frames remain, "
            'return ONLY {"action": "scroll_down"} to scroll down one viewport. '
            "Otherwise return the JSON array with nulls for anything not seen.\n"
        )
    return base

def call_model(content, label):
    global spent
    if spent >= MAX_SPEND:
        raise RuntimeError(f"spend cap {MAX_SPEND} reached at {spent:.4f}")
    body = json.dumps({
        "model": MODEL,
        "messages": [{"role": "user", "content": content}],
        "temperature": 0,
        "max_tokens": 4000,
    }).encode()
    req = urllib.request.Request(API, data=body, headers={
        "Authorization": f"Bearer {KEY}", "Content-Type": "application/json"})
    t0 = time.perf_counter()
    with urllib.request.urlopen(req, timeout=300) as r:
        resp = json.load(r)
    ms = round((time.perf_counter() - t0) * 1000)
    usage = resp.get("usage", {})
    pin = usage.get("prompt_tokens", 0)
    pout = usage.get("completion_tokens", 0)
    cached = (usage.get("prompt_tokens_details") or {}).get("cached_tokens", 0) or 0
    cost = ((pin - cached) * PRICE_IN + cached * PRICE_CACHED + pout * PRICE_OUT) / 1e6
    spent += cost
    text = resp["choices"][0]["message"].get("content") or ""
    calls.append({"label": label, "ms": ms, "prompt_tokens": pin, "completion_tokens": pout,
                  "cached_tokens": cached, "cost": cost, "model": resp.get("model")})
    print(f"call {label}: in {pin} (cached {cached}) out {pout} ${cost:.5f} cum ${spent:.5f} {ms} ms", flush=True)
    return text

def parse_records(text, page):
    m = re.search(r"\[.*\]", text, re.S)
    if not m:
        return None
    try:
        data = json.loads(m.group(0))
    except Exception:
        return None
    if not isinstance(data, list):
        return None
    out = []
    for rec in data[:len(page["records"])]:
        if isinstance(rec, list):
            out.append([None if v is None else str(v) for v in rec])
        else:
            out.append([str(rec)])
    while len(out) < len(page["records"]):
        out.append([])
    return out

def norm(v):
    if v is None:
        return None
    s = unicodedata.normalize("NFC", str(v)).strip()
    s = re.sub(r"\s+", " ", s)
    s = s.replace("£", "").replace("$", "").replace(",", "").strip()
    return s

def field_match(got, want):
    g, w = norm(got), norm(want)
    if g is None or g == "" or g.lower() == "null":
        return "missing"
    try:
        if float(g) == float(w):
            return "correct"
    except ValueError:
        pass
    return "correct" if g == w else "wrong"

def score(page, got):
    fields, records = [], 0
    for i, want_rec in enumerate(page["records"]):
        got_rec = got[i] if got and i < len(got) else []
        row = [field_match(got_rec[j] if j < len(got_rec) else None, want)
               for j, want in enumerate(want_rec)]
        fields.append(row)
        if all(f == "correct" for f in row):
            records += 1
    return {"field_results": fields, "records_correct": records,
            "fields_correct": sum(f == "correct" for r in fields for f in r),
            "fields_wrong": sum(f == "wrong" for r in fields for f in r),
            "fields_missing": sum(f == "missing" for r in fields for f in r)}

def run_arm(arm, rep):
    sess = f"imd-{arm}-{rep}"
    nav(sess, "start")
    pages_out = []
    try:
        for page in PAGES:
            entry = {"page": page["name"], "url": page["url"]}
            p, ms = nav(sess, "goto", page["url"])
            entry["goto_rc"], entry["goto_ms"] = p.returncode, ms
            if p.returncode != 0:
                entry["goto_err"] = p.stderr.strip()[:500]
            raw = ""
            if arm == "ax":
                p, ms = nav(sess, "ax")
                entry["ax_ms"], entry["ax_bytes"] = ms, len(p.stdout.encode())
                raw = call_model(prompt_for(page, arm) + "\nPAGE TREE:\n" + p.stdout,
                                 f"r{rep}-ax-{page['name']}")
                entry["frames"] = 0
            else:
                entry["frames"] = 0
                for frame in range(1, MAX_FRAMES + 1):
                    shot = os.path.join(ROOT, f"shot-{rep}-{page['name']}-{frame}.png")
                    p, ms = nav(sess, "screenshot", "--path", shot)
                    entry["frames"] = frame
                    b64 = base64.b64encode(open(shot, "rb").read()).decode()
                    content = [
                        {"type": "text", "text": prompt_for(page, arm, frame)},
                        {"type": "image_url", "image_url": {"url": f"data:image/png;base64,{b64}"}},
                    ]
                    raw = call_model(content, f"r{rep}-shot-{page['name']}-f{frame}")
                    if '"scroll_down"' in raw and frame < MAX_FRAMES:
                        nav(sess, "eval", "window.scrollBy(0, Math.round(innerHeight*0.9))")
                        time.sleep(0.5)
                        continue
                    break
            entry["raw_output"] = raw[:4000]
            got = parse_records(raw, page)
            entry["parsed"] = got
            entry.update(score(page, got))
            pages_out.append(entry)
            print(arm, rep, page["name"], "records", entry["records_correct"], "/",
                  len(page["records"]), "fields", entry["fields_correct"],
                  "wrong", entry["fields_wrong"], "missing", entry["fields_missing"], flush=True)
            time.sleep(1.0)
    finally:
        nav(sess, "quit")
    return pages_out

def main():
    ver = subprocess.run([NAV, "--version"], capture_output=True, text=True).stdout.strip()
    result = {"navigera": ver, "model": MODEL, "provider": "DeepInfra",
              "reps": REPS, "max_frames": MAX_FRAMES, "max_spend": MAX_SPEND,
              "prices_per_1m": {"in": PRICE_IN, "out": PRICE_OUT, "cached": PRICE_CACHED},
              "arms": {}}
    for rep in range(1, REPS + 1):
        for arm in ["ax", "screenshot"]:
            before = spent
            pages = run_arm(arm, rep)
            key = f"{arm}-rep{rep}"
            result["arms"][key] = {
                "pages": pages,
                "records_correct": sum(p["records_correct"] for p in pages),
                "records_total": sum(len(pg["records"]) for pg in PAGES),
                "fields_correct": sum(p["fields_correct"] for p in pages),
                "fields_total": sum(len(r) for pg in PAGES for r in pg["records"]),
                "cost": spent - before,
            }
            print(key, result["arms"][key]["records_correct"], "/22 records, $",
                  round(result["arms"][key]["cost"], 5), flush=True)
    result["calls"] = calls
    result["total_cost"] = spent
    json.dump(result, open(os.path.join(ROOT, "model-results.json"), "w"), indent=1, ensure_ascii=False)
    print("TOTAL $", round(spent, 5))

if __name__ == "__main__":
    main()
