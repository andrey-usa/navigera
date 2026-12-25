#!/usr/bin/env python3
"""A shop whose pages load again at their own address, for tests/commands.rs
and tests/cdp_servers.rs.

/cart?…    three items, each with a Remove button. `how`: what it does,
           `form` sends a form, `fetch` fetches and then reloads the page,
           `ask` before either: a confirm() comes first. `wait`: how long
           the server takes, ms; `split`: the page's body comes 150 ms
           after its first bytes; `drawn`: a script shows the page once
           its picture is there, 150 ms later; `undo`: buttons that bring
           back what was removed last; `quiet`: no line says what was removed
/login     a sign-in form that comes back with an error and the email;
           `forget`: without the email; `lines`: how many the page has below
/more?…    a list behind a "Load more" that puts the page's number in the
           address (`how=push`), sends a form (`form`), or fetches and then
           reloads (`fetch`); each page takes 150 ms
/links     links and buttons that load no page

`id` names a cart or a list: a new one is as at the start. Prints
`LISTENING http://127.0.0.1:<port>` once it is up.
"""
import sys
import time
from http.server import BaseHTTPRequestHandler
from urllib.parse import parse_qs, urlparse

from local_server import Server

CARTS, LISTS = {}, {}

SEND = """async function send(n, ask) { if (ask && !confirm('Sure?')) return;
  await fetch(location.href, { method: 'POST', body: new URLSearchParams({ n }) }); location.reload(); }"""

LINKS = """<!doctype html><title>Links</title><h1 id=here>Links</h1><p>marks:<span id=o></span></p>
<a href=/nothing>Nothing</a> <a href=/report.csv>Report</a> <a href=#here>Top</a> <a href=/other>Other</a>
<button onclick="history.pushState(0, '', '/links/1')">Push</button>
<button onclick="history.pushState(0, '', '/links/3'); here.textContent = 'Third'">View</button>
<button onclick="fetch('/wait').then(() => { history.pushState(0, '', '/links/2'); document.title = 'Second'; })">Later</button>
<button onclick="o.textContent += ' x'">Mark</button>
<button onclick="setTimeout(() => location.reload(), 30)">Again</button>
<button onclick="this.textContent = 'Saving'; fetch('/wait').then(() => location = '/thanks')">Order</button>"""


def cart(q, items, said, removed):
    how = {
        "form": "name=n",
        "ask-form": """name=n onclick="return confirm('Sure?')\"""",
        "fetch": 'type=button onclick="send(this.value, false)"',
        "ask-fetch": 'type=button onclick="send(this.value, true)"',
    }[q.get("how", "form")]
    rows = "".join(f'<tr><td>{n}<td>${len(n)}<td><button {how} value="{n}">Remove</button></tr>' for n in items)
    status = f"<p role=status>{said}</p>" if said and "quiet" not in q else ""
    if removed and "undo" in q:
        status += "".join(f'<button form=cart {how} value="+{removed[-1]}">Undo {i}</button>' for i in range(20))
    head = "<!doctype html><title>Cart</title>"
    if "drawn" in q:
        head += """<img src=/wait><script>addEventListener('load', () => requestAnimationFrame(() =>
  document.body.append(document.querySelector('template').content)))</script><template>"""
    return f"""{head}<h1>Cart</h1>{status}<p>{len(items)} items</p>
<form id=cart method=post><table><tr><th>Item<th>Price<th>Change</tr>{rows}</table></form>
<p>Free shipping over $50.</p><a href=/help>Help</a> <a href=/terms>Terms</a><script>{SEND}</script>"""


def more(q, page):
    items = "".join(f"<li>Item {i}</li>" for i in range(1, 3 * page + 1))
    how = {"push": "type=button onclick=push()", "form": "", "fetch": "type=button onclick=send(1)"}[q["how"]]
    button = "" if page == 4 else f"<button {how}>Load more</button>"
    return f"""<!doctype html><title>More</title><ul>{items}</ul><form method=post>{button}</form><script>{SEND}
let page = 1; async function push() {{ await fetch('/wait'); page++;
  for (let i = 3 * page - 2; i <= 3 * page; i++) document.querySelector('ul').insertAdjacentHTML('beforeend', '<li>Item ' + i + '</li>');
  history.pushState(0, '', '/more/' + page); if (page === 4) document.querySelector('button').remove(); }}</script>"""


def login(email="", error="", lines=0):
    alert = f"<p role=alert>{error}</p>" if error else ""
    more = "".join(f"<p>Line {i}</p>" for i in range(lines))
    return f"""<!doctype html><title>Sign in</title><h1>Sign in</h1>{alert}<form method=post>
<label>Email <input name=e value="{email}"></label><label>Password <input type=password name=p></label>
<button>Sign in</button></form><a href=/forgot>Forgot your password?</a>{more}"""


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def send(self, body="", status=200, kind="text/html", split=False, **headers):
        data = body.encode()
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        for name, value in headers.items():
            self.send_header(name.replace("_", "-"), value)
        self.end_headers()
        if split:
            self.wfile.flush()
            time.sleep(0.15)
        self.wfile.write(data)

    def do_GET(self):
        url = urlparse(self.path)
        q = {k: v[0] for k, v in parse_qs(url.query).items()}
        if url.path == "/cart":
            new = {"items": ["Alder Clamp", "Birch Hook", "Cedar Latch"], "said": "", "removed": []}
            c = CARTS.setdefault(q.get("id"), new)
            said, c["said"] = c["said"], ""
            self.send(cart(q, c["items"], said, c["removed"]), split="split" in q)
        elif url.path == "/more":
            self.send(more(q, LISTS.setdefault(q.get("id"), 1)))
        elif url.path == "/login":
            self.send(login(lines=int(q.get("lines", 0))))
        elif url.path == "/nothing":
            self.send_response(204)
            self.end_headers()
        elif url.path == "/report.csv":
            self.send("a,b\n", kind="text/csv", Content_Disposition="attachment; filename=report.csv")
        elif url.path == "/wait":
            time.sleep(0.15)
            self.send("ok", kind="text/plain")
        else:
            self.send(LINKS if url.path.startswith("/links") else f"<!doctype html><title>{url.path}</title><h1>{url.path}</h1>")

    def do_POST(self):
        url = urlparse(self.path)
        q = {k: v[0] for k, v in parse_qs(url.query).items()}
        form = {k: v[0] for k, v in parse_qs(self.rfile.read(int(self.headers["Content-Length"])).decode()).items()}
        if url.path == "/login":
            email = "" if "forget" in q else form.get("e", "")
            return self.send(login(email, "Wrong email or password", int(q.get("lines", 0))))
        if url.path == "/more":
            time.sleep(0.15)
            LISTS[q.get("id")] += 1
        else:
            time.sleep(int(q.get("wait", 0)) / 1000)
            c, name = CARTS[q.get("id")], form["n"].lstrip("+")
            if name != form["n"]:
                c["removed"].remove(name)
                c["items"].append(name)
            else:
                c["items"].remove(name)
                c["removed"].append(name)
                c["said"] = f"{name} removed"
        if "fetch" in q.get("how", ""):
            return self.send("ok", kind="text/plain")
        self.send(status=303, Location=self.path)


server = Server(("127.0.0.1", int(sys.argv[1]) if len(sys.argv) > 1 else 0), Handler)
print(f"LISTENING http://127.0.0.1:{server.server_port}", flush=True)
server.serve_forever()
