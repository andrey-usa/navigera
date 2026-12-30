#!/usr/bin/env python3
"""Edge-case pages for tests/edge_cases.rs: each page reproduces one way a
browser driver goes wrong (a page that never finishes loading, a slow
popup, a styled checkbox, a cross-origin iframe, ...).

Serves two origins from one process: the main one on 127.0.0.1 and a second
port reached as `localhost` (a different origin) for cross-origin iframes.
Prints `LISTENING http://127.0.0.1:<port> <other-port>` once both are up.
"""
import http.server
import json
import random
import struct
import sys
import threading
import time
import urllib.parse

from local_server import Server

OTHER = {"port": 0}

def picture(width=600, height=400):
    """A picture with something on every pixel: the browser leaves plain ones
    out of its largest contentful paint."""
    pixels = random.Random(1).randbytes(width * height * 3)
    head = struct.pack("<2sIIIIiiHHIIiiII", b"BM", 54 + len(pixels), 0, 54, 40, width, height, 1, 24, 0, len(pixels), 0, 0, 0, 0)
    return head + pixels

def largest_late(kind):
    """A line of text at once, and the largest thing on the page later: a
    picture in the HTML, a heading that comes with a request, a picture that a
    script puts in after one, and one that doesn't come (or only an icon); a
    background, and a camera that shows picture after picture. Then what the
    page's own list of pictures lacks: one in a shadow root, in an SVG, behind a
    redirect, in front of an element's text. A font holds its text back, and a
    click asks for a picture after the browser closed its list."""
    put = "fetch('/slow?ms=400').then((r) => r.text()).then(() => { big.innerHTML = %s; });"
    box = "width:600px;height:400px;background:url(%s?ms=400)"
    return "<!doctype html><title>late</title><p>Loading…</p><div id=big>" + {
        "html": "<img id=pic src='/picture?ms=400' width=600 height=400></div>",
        "data": "</div><script>" + put % "'<h1 id=head style=\"font-size:80px\">The heading</h1>'" + "</script>",
        "script": "</div><script>" + put % "'<img id=pic src=\"/picture?ms=400\" width=600 height=400>'" + "</script>",
        "icon": "</div><style>.dot { width: 2px; height: 2px }</style><script>onload = () => { big.innerHTML = '<img src=\"/picture?ms=9000\" width=9 height=9><img src=\"/picture?ms=9001\" class=dot>'; };</script>",
        "background": "</div><script>onload = () => { big.innerHTML = '<div id=pic style=\"width:600px;height:400px;background:url(/picture?ms=400)\"></div>'; };</script>",
        "shadow": "</div><script>onload = () => { big.attachShadow({ mode: 'open' }).innerHTML = '<img src=\"/picture?ms=400\">'; };</script>",
        "svg": "</div><script>onload = () => { big.innerHTML = '<svg width=600 height=400><image id=pic href=\"/picture?ms=400\" width=600 height=400 /></svg>'; };</script>",
        "redirect": "</div><script>onload = () => { big.innerHTML = '<div id=pic style=\"" + box % "/moved" + "\"></div>'; };</script>",
        "before": "</div><style>.on::before { content: ''; display: block; " + box % "/picture" + " }</style><script>onload = () => { big.className = 'on'; };</script>",
        "font": "</div><style>@font-face { font-family: Late; src: url(/slow?ms=400) }</style><script>onload = () => { big.innerHTML = '<h1 id=head style=\"font:80px Late\">The heading</h1>'; };</script>",
        "click": "</div><button id=more onclick=\"big.innerHTML = '<img src=/picture?ms=9000 width=600 height=400>'\">More</button>",
        "camera": "<img id=cam></div><script>onload = () => { let n = 0; cam.onload = () => { cam.src = '/picture?ms=100&n=' + n++; }; cam.src = '/picture?ms=0'; };</script>",
        "never": "</div><script>onload = () => { big.innerHTML = '<img src=\"/picture?ms=9000\" width=600 height=400>'; };</script>",
    }[kind]

def shadow_rows(row):
    """100 rows of `row` ({i}: the row's number), a card after every 25th."""
    return (
        "<!doctype html><title>rows</title><div id=list>\n"
        + "\n".join(f"<div>{row.replace('{i}', str(i))}</div>"
                    + (f'<x-row-card data-n="{i}"></x-row-card>' if i % 25 == 24 else "") for i in range(100))
        + """</div><script>
customElements.define('x-row-card', class extends HTMLElement { constructor() { super();
  this.attachShadow({ mode: 'open' }).innerHTML = '<p>card ' + this.dataset.n + '</p>'; } });
</script>"""
    )


PAGES = {
    # A visually hidden checkbox under a styled box, inside its label.
    "/checkbox": """<!doctype html><title>cb</title><style>
label{position:relative;display:inline-block;padding:4px}
input{position:absolute;left:4px;top:4px;margin:0;width:20px;height:20px}
.box{position:relative;display:inline-block;width:20px;height:20px;background:#ccc}
</style><label><input type=checkbox id=agree><span class=box></span> I agree</label>
<div id=out></div><script>agree.addEventListener('click',e=>out.textContent='trusted='+e.isTrusted+' checked='+agree.checked)</script>""",
    # HTML5 drag and drop (a draggable card onto a column), and a slider
    # that follows the mouse while the button is held.
    "/drag": """<!doctype html><title>drag</title><style>
#card{width:80px;height:30px;background:#9cf} .col{width:120px;height:80px;border:1px solid #888;margin:8px;display:inline-block}
#track{position:relative;width:300px;height:20px;background:#ddd;margin-top:20px} #knob{position:absolute;left:0;top:0;width:20px;height:20px;background:#333}
</style><div id=todo class=col><div id=card draggable=true>Task 1</div></div><div id=done class=col>Done</div>
<div id=track><div id=knob></div></div><div id=out></div><script>
card.addEventListener('dragstart', e => e.dataTransfer.setData('text/plain', 'card'));
done.addEventListener('dragover', e => e.preventDefault());
done.addEventListener('drop', e => { e.preventDefault(); if (e.dataTransfer.getData('text/plain') === 'card') done.appendChild(card); out.textContent = 'dropped'; });
let held = false;
knob.addEventListener('mousedown', () => held = true);
document.addEventListener('mousemove', e => { if (held) knob.style.left = Math.max(0, Math.min(280, e.clientX - track.getBoundingClientRect().left - 10)) + 'px'; });
document.addEventListener('mouseup', () => { if (held) out.textContent = 'knob ' + knob.style.left; held = false; });
</script>""",
    # The <title> repeats a link's text exactly.
    "/title": """<!doctype html><title>Products</title><nav><a href="/landed">All products</a></nav>""",
    "/landed": """<!doctype html><title>Landed</title><h1>landed</h1>""",
    "/xframe": """<!doctype html><title>outer</title><h1>outer</h1>
<iframe id=f src="http://localhost:{other}/inner" width=400 height=200 style="margin-top:300px"></iframe>""",
    "/sframe": """<!doctype html><title>outer</title><h1>outer</h1>
<iframe id=f src="/inner" width=400 height=200 style="margin-top:300px"></iframe>""",
    "/inner": """<!doctype html><title>inner</title><button id=b onclick="this.textContent='clicked trusted='+event.isTrusted">Pay now</button>""",
    "/popup": """<!doctype html><title>opener</title><a href="/slow?ms=1500" target=_blank>open slow</a>""",
    "/hanglink": """<!doctype html><title>hl</title><a href="/hang">go hang</a>""",
    "/upload": """<!doctype html><title>up</title><input type=file id=f><div id=o></div><script>f.onchange=()=>o.textContent=f.files[0].name+':'+f.files[0].size</script>""",
    # A hidden copy ahead of the visible element.
    "/twice": """<!doctype html><title>two</title><div class=t style="display:none">hidden</div><div class=t>shown</div>""",
    # Console output of every kind, a handler that throws, a missing
    # resource, a fetch with a JSON body.
    "/console": """<!doctype html><title>console</title>
<script>console.log('hello', {a: 1, b: 'x'}, [1, 2]); console.warn('careful'); console.error('bad thing');
fetch('/api/echo?x=1', {method: 'POST', headers: {'content-type': 'application/json'}, body: JSON.stringify({q: 'widget'})})
  .then(r => r.json()).then(d => { document.title = 'echo ' + d.got; });</script>
<button id=boom onclick="cartTotal.recompute()">boom</button><img src="/missing.png" alt="">""",
    # Elements found by role, label, placeholder and test id; states.
    # Two WebMCP tools: one read-only, one that changes the page.
    "/webmcp": """<!doctype html><title>webmcp</title><p id=count>0</p>
<script>
if (document.modelContext) {
  document.modelContext.registerTool({name: 'read_count', description: 'the counter', annotations: {readOnlyHint: true},
    execute: () => ({content: [{type: 'text', text: count.textContent}]})});
  document.modelContext.registerTool({name: 'add', description: 'add n to the counter',
    inputSchema: {type: 'object', properties: {n: {type: 'number'}}, required: ['n']},
    execute: ({n}) => { count.textContent = +count.textContent + n; return {content: [{type: 'text', text: count.textContent}]}; }});
}
</script>""",
    "/form": """<!doctype html><title>form</title>
<form><label for=em>Email address</label><input id=em type=email placeholder="you@example.com">
<label><input type=checkbox id=terms> I accept the terms</label>
<label><input type=checkbox id=news checked> Newsletter</label>
<input id=ro value="fixed" readonly><input id=off disabled value="no">
<button type=button data-testid=save-btn onclick="out.textContent='saved'">Save</button>
<button type=button onclick="out.textContent='cancel'">Cancel</button>
<ul><li>one</li><li>two</li><li>three</li></ul>
<div id=dbl ondblclick="this.textContent='double ' + event.isTrusted" style="width:80px;height:30px;background:#eee">dbl me</div>
<div id=hide style="display:none">hidden</div><a href="#x" title="Go" style="color:rgb(255, 0, 0)">link</a></form>
<p id=out></p><p id=keys></p>
<script>document.addEventListener('keydown', e => keys.textContent += 'd:' + e.key + (e.shiftKey ? '(shift)' : '') + ' ');
document.addEventListener('keyup', e => keys.textContent += 'u:' + e.key + ' ');</script>""",
    "/passkey": """<!doctype html><title>passkey</title>
<button id=reg onclick="reg()">Create a passkey</button><button id=login onclick="login()">Sign in with a passkey</button><p id=out>idle</p>
<script>
const pk = (o) => Object.assign({ challenge: new Uint8Array(16), timeout: 3000 }, o);
async function reg() { try {
  const c = await navigator.credentials.create({ publicKey: pk({ rp: { name: 'Shop', id: location.hostname },
    user: { id: new TextEncoder().encode('ada'), name: 'ada@example.com', displayName: 'Ada' },
    pubKeyCredParams: [{ type: 'public-key', alg: -7 }],
    authenticatorSelection: { residentKey: 'required', userVerification: 'required' } }) });
  out.textContent = 'created ' + c.id; } catch (e) { out.textContent = 'error ' + e.name; } }
async function login() { try {
  const c = await navigator.credentials.get({ publicKey: pk({ rpId: location.hostname, userVerification: 'required' }) });
  out.textContent = 'signed in as ' + new TextDecoder().decode(c.response.userHandle); } catch (e) { out.textContent = 'error ' + e.name; } }
</script>""",
    "/to-missing": """<!doctype html><title>start</title><a href="/status?code=404">gone</a>""",
    # Text in open shadow roots: a custom element defined after its tag
    # was parsed (so its root is attached late), a root inside a root, a
    # slot showing a light child, a light child no slot shows, and a
    # closed root, which a page's own scripts cannot read either.
    "/shadow": """<!doctype html><title>shadow</title><h1>Orders</h1>
<x-card></x-card>
<div id=host><span slot=s>slotted line</span><span>unslotted light text</span></div>
<p>Footer</p>
<script>
customElements.define('x-inner', class extends HTMLElement { constructor() { super();
  this.attachShadow({ mode: 'open' }).innerHTML = '<p>nested root text</p>'; } });
customElements.define('x-card', class extends HTMLElement { constructor() { super();
  this.attachShadow({ mode: 'open' }).innerHTML = '<div><span>card</span> <button type=button>Open</button></div><x-inner></x-inner>'; } });
host.attachShadow({ mode: 'open' }).innerHTML = '<style>p { color: red }</style><p>shadow paragraph</p><slot name=s></slot>';
const closed = document.createElement('div'); document.body.appendChild(closed);
closed.attachShadow({ mode: 'closed' }).innerHTML = '<p>closed root text</p>';
</script>""",
    # A long list with a custom element after every 25th row: text reads
    # the list by one innerText and puts each card's text in its place.
    # "/shadow-same": the rows are all alike, so a card's place is not
    # sure and text walks the rows one by one; the same text either way.
    "/shadow-rows": shadow_rows("row {i}"),
    "/shadow-same": shadow_rows("same row"),
    "/keys": """<!doctype html><title>keys</title><input id=i autofocus><p id=p>no form here</p>""",
    # A single-page app: the list arrives by fetch, then renders a beat later.
    "/spa": """<!doctype html><title>spa</title><p id=s role=status>Loading items…</p><script>
fetch('/slow?ms=300').then(r => r.text()).then(() => setTimeout(() => { s.textContent = 'Loaded 3 items' }, 200))</script>""",
    "/counter": """<!doctype html><title>counter</title><p>Page <span id=n>0</span></p><button id=next onclick="n.textContent=+n.textContent+1">Next page</button>""",
    "/prompt": """<!doctype html><title>prompt</title><button onclick="o.textContent='got:'+prompt('Name?','Ada')">ask</button><div id=o></div>""",
    # A list behind "Load more": each page by fetch from the same URL (as
    # a poll would be), the button disabled and renamed while it loads,
    # removed after the fourth page.
    "/more": """<!doctype html><title>more</title><ul id=l></ul><button id=m>Load more</button><script>
let page = 0;
async function load() {
  m.disabled = true; m.textContent = 'Loading…';
  await fetch('/slow?ms=250&page=' + page);
  for (let i = 1; i <= 3; i++) { const li = document.createElement('li'); li.textContent = 'item ' + (page * 3 + i); l.append(li); }
  page += 1;
  if (page < 4) { m.disabled = false; m.textContent = 'Load more'; } else m.remove();
}
m.onclick = load; load();
</script>""",
}


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_GET(self):
        url = urllib.parse.urlparse(self.path)
        query = urllib.parse.parse_qs(url.query)
        if url.path == "/hang":
            # Commits, renders a heading, then never finishes the document.
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(b"<!doctype html><title>hang</title><h1>partial</h1>" + b" " * 2048)
            self.wfile.flush()
            time.sleep(600)
            return
        if url.path == "/auth":
            # HTTP basic auth: ada / lovelace.
            if self.headers.get("Authorization") != "Basic YWRhOmxvdmVsYWNl":
                self.send_response(401)
                self.send_header("WWW-Authenticate", 'Basic realm="edge"')
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            body = b"<!doctype html><title>members</title><h1>welcome ada</h1>"
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if url.path == "/api/whoami":
            return self.whoami("")
        if url.path == "/api/hop":
            # On to another host (this server by its other name), with a
            # cookie for that host on the way: neither the caller's
            # credentials nor the cookie may arrive there.
            self.send_response(302)
            self.send_header("Set-Cookie", "planted=p; Domain=localhost; Path=/")
            self.send_header("Location", "http://localhost:%d/api/whoami" % self.server.server_address[1])
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if url.path == "/missing.png":
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if url.path == "/moved":
            self.send_response(302)
            self.send_header("Location", "/picture?" + url.query)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if url.path == "/picture":
            time.sleep(int(query.get("ms", ["0"])[0]) / 1000)
            body = picture()
            self.send_response(200)
            self.send_header("Content-Type", "image/bmp")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if url.path == "/status":
            # A document that is not the page asked for: the server's error
            # page (?code=), or a bot challenge as its service answers one
            # (?challenge=cloudflare|vercel|aws); &marker=1 adds the script
            # Cloudflare's challenge page defines `_cf_chl_opt` in.
            code = int(query.get("code", ["404"])[0])
            kind = query.get("challenge", [""])[0]
            title, headers, script = "error %d" % code, {}, ""
            if kind == "cloudflare":
                code, title, headers = 403, "Just a moment...", {"cf-mitigated": "challenge", "Server": "cloudflare"}
                if query.get("marker"):
                    script = "<script>window._cf_chl_opt = { cType: 'managed' };</script>"
            elif kind == "vercel":
                code, title, headers = 429, "Vercel Security Checkpoint", {"x-vercel-mitigated": "challenge"}
            elif kind == "aws":
                code, title, headers = 202, "", {"x-amzn-waf-action": "challenge"}
            body = ("<!doctype html><title>%s</title>%s<h1>%s</h1>" % (title, script, title or "checking")).encode()
            self.send_response(code)
            self.send_header("Content-Type", "text/html")
            for name, value in headers.items():
                self.send_header(name, value)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if url.path == "/slow":
            time.sleep(int(query.get("ms", ["1000"])[0]) / 1000)
            body = b"<!doctype html><title>slow</title><h1>slow page</h1>"
        elif url.path == "/largest-late":
            body = largest_late(query["kind"][0]).encode()
        elif url.path in PAGES:
            body = PAGES[url.path].replace("{other}", str(OTHER["port"])).encode()
        else:
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


    def whoami(self, body):
        """What a request brought: its method, the names of its cookies
        (never their values) and the length of the `sid` one, its body."""
        jar = dict(c.strip().split("=", 1) for c in self.headers.get("Cookie", "").split(";") if "=" in c)
        out = json.dumps({"method": self.command, "cookies": sorted(jar), "sid_length": len(jar.get("sid", "")),
                          "authorization": "Authorization" in self.headers,
                          "content_type": self.headers.get("Content-Type", ""), "body": body}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(out)))
        self.end_headers()
        self.wfile.write(out)

    def do_POST(self):
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length).decode("utf-8", "replace")
        if urllib.parse.urlparse(self.path).path == "/api/whoami":
            return self.whoami(body)
        if urllib.parse.urlparse(self.path).path == "/api/sign-in":
            # A sign-in through the API: an HttpOnly session cookie, then
            # on to who the caller now is.
            self.send_response(303)
            self.send_header("Set-Cookie", "fresh=f-0123456789; Path=/; HttpOnly")
            self.send_header("Location", "/api/whoami")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if urllib.parse.urlparse(self.path).path == "/api/echo":
            out = ('{"got": %s, "len": %d}' % (json.dumps(body), len(body))).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(out)))
            self.end_headers()
            self.wfile.write(out)
            return
        self.send_response(404)
        self.send_header("Content-Length", "0")
        self.end_headers()


def main():
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 0
    main_srv = Server(("127.0.0.1", port), Handler)
    other_srv = Server(("127.0.0.1", 0), Handler)
    OTHER["port"] = other_srv.server_address[1]
    threading.Thread(target=other_srv.serve_forever, daemon=True).start()
    print(f"LISTENING http://127.0.0.1:{main_srv.server_address[1]} {OTHER['port']}", flush=True)
    main_srv.serve_forever()


if __name__ == "__main__":
    main()
