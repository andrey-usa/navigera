# Fixture pages replicated exactly from turbo-browser-mcp benchmarks/benchmark.mjs
# (buildDenseHtml / buildComplexFormHtml at commit 5edc854, v0.7.8).
import hashlib, http.server, threading

def dense_html():
    nav = "\n".join(
        f'<a href="#section-{i}" class="nav-link inline-flex items-center px-3 py-2 text-xs font-medium text-slate-300">Nav Workspace {i+1}</a>'
        for i in range(8))
    rows = "\n".join(
        '<div class="flex items-center justify-between border-b border-slate-800 py-2 px-3">'
        f'<span class="badge bg-emerald-900 text-emerald-200 text-xs">ENV-{i % 4}</span>'
        f'<button type="button" id="btn-{i}" class="px-3 py-1.5 rounded bg-slate-800 text-sm text-white hover:bg-slate-700">'
        '<svg width="12" height="12" aria-hidden="true"><circle cx="6" cy="6" r="5"></circle></svg>'
        f'Inventory Action Row Item #{i} - Configure Settings'
        '</button></div>' for i in range(140))
    return f"""<!doctype html>
<html>
<head><title>Dense SaaS Operations Console</title></head>
<body>
  <header class="top-nav"><nav aria-label="Primary">{nav}</nav></header>
  <main>
    <h1>Operations Console</h1>
    <p>Production inventory grid with 140 interactive controls and live dynamic token fields.</p>
    <button id="add-field" type="button" onclick="document.getElementById('host').innerHTML='<input aria-label=DynamicToken type=text placeholder=Token />'">Add Dynamic Field</button>
    <div id="host"></div>
    <section aria-label="Action Rows">{rows}</section>
  </main>
</body>
</html>"""

def form_html():
    chrome = " ".join(f'<a href="#guide-{i}" class="text-xs text-slate-500">Application Policy Section {i+1}</a>' for i in range(24))
    faq = "\n".join(f'<p class="help-item">Guideline #{i+1}: verify work authorization, portfolio links, and availability window before submitting.</p>' for i in range(12))
    countries = "".join(f'<option value="{v}">{label}</option>' for v, label in
        [("", "Select Country"), ("vn", "Vietnam"), ("sg", "Singapore"), ("jp", "Japan"),
         ("us", "United States"), ("ca", "Canada"), ("de", "Germany"), ("au", "Australia")])
    return f"""<!doctype html>
<html>
<head><title>Senior Engineer Application Form</title></head>
<body>
  <header><nav aria-label="Header Links">{chrome}</nav></header>
  <aside aria-label="Candidate FAQ">{faq}</aside>
  <main>
    <h1>Senior Engineer Application</h1>
    <form id="bench-form" onsubmit="event.preventDefault()">
      <div><label for="f-name">Full Name</label><input id="f-name" type="text" required /></div>
      <div><label for="f-email">Email Address</label><input id="f-email" type="email" required /></div>
      <div><label for="f-phone">Phone Number</label><input id="f-phone" type="tel" /></div>
      <div><label for="f-url">Portfolio URL</label><input id="f-url" type="url" /></div>
      <div><label for="f-date">Availability Date</label><input id="f-date" type="date" /></div>
      <div><label for="f-country">Country</label><select id="f-country">{countries}</select></div>
      <fieldset>
        <legend>Experience Level</legend>
        <label><input id="exp-0" type="radio" name="exp" value="0-1" /> 0-1 years</label>
        <label><input id="exp-2" type="radio" name="exp" value="2-4" /> 2-4 years</label>
        <label><input id="exp-5" type="radio" name="exp" value="5+" /> 5+ years</label>
        <label><input id="exp-10" type="radio" name="exp" value="10+" /> 10+ years</label>
      </fieldset>
      <div><label><input id="f-remote" type="checkbox" /> Open to remote work</label></div>
      <div>
        <label id="lbl-note">Cover Note</label>
        <div id="f-note" contenteditable="true" role="textbox" aria-label="Cover Note" style="min-height:48px;border:1px solid #999"></div>
      </div>
      <div><label><input id="f-terms" type="checkbox" /> Accept Terms</label></div>
      <div style="margin-top:12px">
        <label for="f-resume">Resume PDF</label><input id="f-resume" type="file" accept=".pdf" />
      </div>
      <button type="submit">Submit Application</button>
    </form>
  </main>
</body>
</html>"""

PAGES = {"/dense": dense_html(), "/complex-form": form_html(),
         "/warmup": "<!doctype html><html><head><title>Warmup</title></head><body><h1>Ready</h1></body></html>"}
HASHES = {k: hashlib.sha256(v.encode()).hexdigest()[:16] for k, v in PAGES.items()}

def serve():
    class H(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            body = PAGES.get(self.path.split("?")[0], PAGES["/warmup"]).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers(); self.wfile.write(body)
        def log_message(self, *a): pass
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv, f"http://127.0.0.1:{srv.server_address[1]}"

def deterministic_pdf(target=49152):
    # Same construction as makeDeterministicPdfBuffer in benchmark.mjs.
    header = b"%PDF-1.4\n% Bench deterministic resume payload\n"
    footer = b"\n%%EOF\n"
    body = bytearray()
    seed = 0x13579bdf
    for _ in range(target - len(header) - len(footer)):
        seed ^= (seed << 13) & 0xffffffff; seed &= 0xffffffff
        seed ^= seed >> 17
        seed ^= (seed << 5) & 0xffffffff; seed &= 0xffffffff
        body.append(seed & 0xff)
    return header + bytes(body) + footer
