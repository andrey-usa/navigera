#!/usr/bin/env python3
"""turbo-browser-mcp 0.7.8 vs navigera 0.20.0 on turbo's own fixtures.
Both arms via MCP stdio, same local fixture server, o200k_base counts.
Payload convention follows turbo benchmarks/benchmark.mjs where applicable:
form/upload payload = JSON(args) + newline + result text."""
import json, os, statistics, sys, tempfile
import tiktoken
from fixtures import serve, HASHES, deterministic_pdf
from mcpclient import MCP

enc = tiktoken.get_encoding("o200k_base")
def tok(s): return len(enc.encode(s))
def cell(text, ms): return {"chars": len(text), "tokens": tok(text), "ms": round(ms, 1), "text": text}
def med(cells):
    return {"chars": int(statistics.median(c["chars"] for c in cells)),
            "tokens": int(statistics.median(c["tokens"] for c in cells)),
            "tokens_all": [c["tokens"] for c in cells],
            "ms_median": round(statistics.median(c["ms"] for c in cells), 1),
            "ms_all": [c["ms"] for c in cells], "sample": cells[0]["text"][:600]}

REPS = 3
srv, base = serve()
pdf_path = os.path.join(os.getcwd(), "Trung_Thanh_Resume.pdf")
with open(pdf_path, "wb") as f: f.write(deterministic_pdf())
print("base", base, "fixture hashes", HASHES, "pdf", pdf_path, os.path.getsize(pdf_path))

FORM_VALUES = dict(name="Trung Thanh", email="bench@example.com", phone="+84-900-123-456",
                   url="https://github.com/Tthanh2k6", date="2026-12-01")

# ---------------- turbo arm ----------------
def turbo_arm():
    t = MCP(["node", "../turbo-src/src/index.mjs", "--mode", "launch", "--headless"], env=dict(os.environ))
    init, _ = t.initialize(); tools = t.tools()
    out = {"server": init.get("serverInfo"), "instructions": init.get("instructions", ""), "tools": tools}
    snap, delta, click, full_after, snap_uncapped, delta_uncapped = [], [], [], [], [], []
    form, form_result_only, form_lean, upload = [], [], [], []
    t.close()
    for rep in range(REPS):
        t = MCP(["node", "../turbo-src/src/index.mjs", "--mode", "launch", "--headless"], env=dict(os.environ))
        t.initialize()
        t.call("tabs_batch", {"operations": [{"action": "open", "url": base + "/dense", "waitUntil": "load"}]})
        r = t.call("inspect_compact", {"mode": "interactive", "maxChars": 4000}); snap.append(cell(r["text"], r["ms"]))
        r = t.call("act_fast", {"action": "click", "selector": "#add-field"}); click.append(cell(r["text"], r["ms"]))
        r = t.call("inspect_compact", {"mode": "interactive", "onlyChanged": True, "maxChars": 4000}); delta.append(cell(r["text"], r["ms"]))
        r = t.call("inspect_compact", {"mode": "interactive", "maxChars": 100000}); full_after.append(cell(r["text"], r["ms"]))
        # variant: uncapped first snapshot, then delta
        t.call("tabs_batch", {"operations": [{"action": "open", "url": base + "/dense", "waitUntil": "load"}]})
        r = t.call("inspect_compact", {"mode": "interactive", "maxChars": 100000}); snap_uncapped.append(cell(r["text"], r["ms"]))
        t.call("act_fast", {"action": "click", "selector": "#add-field"})
        r = t.call("inspect_compact", {"mode": "interactive", "onlyChanged": True, "maxChars": 4000}); delta_uncapped.append(cell(r["text"], r["ms"]))
        # form
        t.call("tabs_batch", {"operations": [{"action": "open", "url": base + "/complex-form", "waitUntil": "load"}]})
        args = {"fields": [
            {"keys": ["full name"], "value": FORM_VALUES["name"]},
            {"keys": ["email"], "value": FORM_VALUES["email"]},
            {"keys": ["phone"], "value": FORM_VALUES["phone"]},
            {"keys": ["portfolio"], "value": FORM_VALUES["url"]},
            {"keys": ["availability"], "value": FORM_VALUES["date"]},
            {"keys": ["country"], "option": "Vietnam"},
            {"check": "5+ years"}, {"check": "Open to remote work"},
            {"keys": ["cover note"], "value": "Automated 10-field form benchmark note."},
            {"check": "Accept Terms"}],
            "returnSnapshot": True, "snapshotMode": "forms"}
        r = t.call("smart_fill_form", args)
        assert not r["isError"], r["text"]
        form.append(cell(json.dumps(args) + "\n" + r["text"], r["ms"]))
        form_result_only.append(cell(r["text"], r["ms"]))
        v = t.call("evaluate_js", {"expression": "JSON.stringify({name:document.getElementById('f-name').value,email:document.getElementById('f-email').value,country:document.getElementById('f-country').value,exp:document.querySelector('input[name=exp]:checked')?.value,remote:document.getElementById('f-remote').checked,terms:document.getElementById('f-terms').checked,note:document.getElementById('f-note').textContent})"})
        out.setdefault("form_verify", []).append(v["text"])
        # upload
        uargs = {"action": "upload", "selector": "#f-resume", "file": pdf_path}
        r = t.call("act_fast", uargs)
        assert not r["isError"], r["text"]
        upload.append(cell(json.dumps(uargs) + "\n" + r["text"], r["ms"]))
        v = t.call("evaluate_js", {"expression": "(()=>{const f=document.getElementById('f-resume').files[0];return f?f.name+':'+f.size:'none'})()"})
        out.setdefault("upload_verify", []).append(v["text"])
        # lean form variant: no return snapshot
        t.call("tabs_batch", {"operations": [{"action": "open", "url": base + "/complex-form", "waitUntil": "load"}]})
        lean_args = dict(args); lean_args["returnSnapshot"] = False
        r = t.call("smart_fill_form", lean_args)
        assert not r["isError"], r["text"]
        form_lean.append(cell(json.dumps(lean_args) + "\n" + r["text"], r["ms"]))
        t.close()
    # core tools schema
    tc = MCP(["node", "../turbo-src/src/index.mjs", "--mode", "launch", "--headless", "--tools", "core"], env=dict(os.environ))
    tc.initialize(); out["tools_core"] = tc.tools(); tc.close()
    out["cells"] = {k: med(v) for k, v in dict(
        dense_snapshot_capped4000=snap, post_click_click_output=click, post_click_delta=delta,
        dense_snapshot_uncapped=snap_uncapped, post_click_delta_after_uncapped=delta_uncapped,
        full_snapshot_after_click=full_after, form_args_plus_result=form,
        form_result_only=form_result_only, form_lean_args_plus_result=form_lean, upload_args_plus_result=upload).items()}
    return out

# ---------------- navigera arm ----------------
def navigera_arm():
    n = MCP(["npx", "-y", "navigera@0.20.0", "mcp"], env=dict(os.environ))
    init, _ = n.initialize(); tools = n.tools()
    more = json.loads(n.call("browser_more", {})["text"])
    out = {"server": init.get("serverInfo"), "instructions": init.get("instructions", ""),
           "tools": tools, "tools_more": more}
    snap, click, full_after, snap_limit = [], [], [], []
    form, form_result_only, form_scoped, form_lean, upload = [], [], [], [], []
    n.close()
    for rep in range(REPS):
        n = MCP(["npx", "-y", "navigera@0.20.0", "mcp"], env=dict(os.environ))
        n.initialize()
        n.call("browser_navigate", {"url": base + "/dense"})
        r = n.call("browser_snapshot", {}); snap.append(cell(r["text"], r["ms"]))
        r = n.call("browser_snapshot", {"limit": 60}); snap_limit.append(cell(r["text"], r["ms"]))
        r = n.call("browser_click", {"selector": "#add-field"}); click.append(cell(r["text"], r["ms"]))
        assert "DynamicToken" in r["text"], r["text"]
        r = n.call("browser_snapshot", {}); full_after.append(cell(r["text"], r["ms"]))
        # form via browser_run, one call
        n.call("browser_navigate", {"url": base + "/complex-form"})
        steps = [
            {"op": "fill", "selector": "#f-name", "value": FORM_VALUES["name"]},
            {"op": "fill", "selector": "#f-email", "value": FORM_VALUES["email"]},
            {"op": "fill", "selector": "#f-phone", "value": FORM_VALUES["phone"]},
            {"op": "fill", "selector": "#f-url", "value": FORM_VALUES["url"]},
            {"op": "fill", "selector": "#f-date", "value": FORM_VALUES["date"]},
            {"op": "select", "selector": "#f-country", "values": ["vn"]},
            {"op": "click", "selector": "#exp-5"},
            {"op": "click", "selector": "#f-remote"},
            {"op": "fill", "selector": "#f-note", "value": "Automated 10-field form benchmark note."},
            {"op": "click", "selector": "#f-terms"}]
        args = {"steps": steps}
        r = n.call("browser_run", args)
        assert not r["isError"], r["text"]
        form.append(cell(json.dumps(args) + "\n" + r["text"], r["ms"]))
        form_result_only.append(cell(r["text"], r["ms"]))
        # lean + verified-scoped variants on a fresh form page
        n.call("browser_navigate", {"url": base + "/complex-form"})
        lean_args = {"steps": steps, "snapshot": False}
        rl = n.call("browser_run", lean_args)
        assert not rl["isError"], rl["text"]
        form_lean.append(cell(json.dumps(lean_args) + "\n" + rl["text"], rl["ms"]))
        r2 = n.call("browser_snapshot", {"selector": "form"})
        form_scoped.append(cell(rl["text"] + "\n" + r2["text"], rl["ms"] + r2["ms"]))
        n.call("browser_navigate", {"url": base + "/complex-form"})
        n.call("browser_run", lean_args)
        v = n.call("browser_evaluate", {"expression": "JSON.stringify({name:document.getElementById('f-name').value,email:document.getElementById('f-email').value,country:document.getElementById('f-country').value,exp:document.querySelector('input[name=exp]:checked')?.value,remote:document.getElementById('f-remote').checked,terms:document.getElementById('f-terms').checked,note:document.getElementById('f-note').textContent})"})
        out.setdefault("form_verify", []).append(v["text"])
        uargs = {"selector": "#f-resume", "paths": [pdf_path]}
        r = n.call("browser_file_upload", uargs)
        assert not r["isError"], r["text"]
        upload.append(cell(json.dumps(uargs) + "\n" + r["text"], r["ms"]))
        v = n.call("browser_evaluate", {"expression": "(()=>{const f=document.getElementById('f-resume').files[0];return f?f.name+':'+f.size:'none'})()"})
        out.setdefault("upload_verify", []).append(v["text"])
        n.close()
    out["cells"] = {k: med(v) for k, v in dict(
        dense_snapshot=snap, dense_snapshot_limit60=snap_limit, post_click_change_report=click,
        full_snapshot_after_click=full_after, form_args_plus_result=form,
        form_result_only=form_result_only, form_lean_args_plus_result=form_lean, form_lean_plus_form_snapshot=form_scoped,
        upload_args_plus_result=upload).items()}
    return out

def schema_stats(tools):
    full = json.dumps(tools, separators=(",", ":"))
    compact = json.dumps([{k: v for k, v in t.items() if k != "annotations"} for t in tools], separators=(",", ":"))
    return {"count": len(tools), "full_chars": len(full), "full_tokens": tok(full),
            "compact_chars": len(compact), "compact_tokens": tok(compact)}

turbo = turbo_arm(); print("turbo done")
nav = navigera_arm(); print("navigera done")
results = {
    "fixture_hashes_sha256_16": HASHES, "reps": REPS, "tokenizer": "tiktoken o200k_base",
    "turbo": {"server": turbo["server"], "cells": turbo["cells"],
              "schema_all": schema_stats(turbo["tools"]), "schema_core": schema_stats(turbo["tools_core"]),
              "instructions_tokens": tok(turbo["instructions"]), "instructions_chars": len(turbo["instructions"]),
              "form_verify": turbo["form_verify"], "upload_verify": turbo["upload_verify"]},
    "navigera": {"server": nav["server"], "cells": nav["cells"],
                 "schema_default": schema_stats(nav["tools"]), "schema_more": schema_stats(nav["tools_more"]),
                 "instructions_tokens": tok(nav["instructions"]), "instructions_chars": len(nav["instructions"]),
                 "form_verify": nav["form_verify"], "upload_verify": nav["upload_verify"]},
}
with open("../results.json", "w") as f: json.dump(results, f, indent=1)
for arm in ("turbo", "navigera"):
    print("\n==", arm, results[arm]["server"])
    for k, v in results[arm]["cells"].items():
        print(f"{k}: {v['chars']} chars, {v['tokens']} tok, {v['ms_median']} ms median")
    print("schema", {k: v for k, v in results[arm].items() if k.startswith("schema")})
    print("instructions tok", results[arm]["instructions_tokens"])
    print("form_verify", results[arm]["form_verify"][0])
    print("upload_verify", results[arm]["upload_verify"])
srv.shutdown()
