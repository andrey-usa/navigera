"""The site of tests/new_tab.rs: pages that open tabs, and a page that says
what it had when its own script ran, which is before navigera hears of it.

GET /log: the page requests since the last look, as
`<address> <X-Mine header> <first word of the User-Agent> <who signed in>`.

GET /go: the page whose "later" was clicked opens its tab, as soon as this is
answered.
"""

import base64
import json
import threading
from http.server import BaseHTTPRequestHandler

from local_server import Server

OPENER = """<!doctype html><title>start</title><h1>Start</h1>
<p><a target=_blank href="/page?link">link</a>
<p><a target=_blank href="/private?link">private</a>
<p><button onclick="window.open('/page?open')">open</button>
<p><button onclick="window.open(OTHER + '/page?other')">other</button>
<p><button onclick="window.open('/page?noopener', '_blank', 'noopener')">noopener</button>
<p><button onclick="blank = window.open(); blank.document.title = 'blank'">blank</button>
<p><button onclick="setTimeout(later, 1000)">later</button>
<p><button onclick="written = window.open().document; written.write(WRITTEN); written.close()">written</button>
<p><button onclick="window.open('/page?brief').close()">brief</button>
<p><a target=_blank href="/file">file</a>
<p><iframe title=frame src="/frame"></iframe>
<script>
OTHER = location.origin.replace('127.0.0.1', 'localhost')
WRITTEN = '<title>written</title><h1>Written</h1><iframe src="/page?inside"></iframe>'
async function later() {
  await fetch('/wait')
  // More than the socket of a session holds.
  for (let i = 0; i < 400; i++) console.log('x'.repeat(1000))
  window.open('/page?later')
}
</script>"""

PAGE = """<!doctype html><title>page</title><h1>Page</h1><p id=first></p><script>
first.textContent = JSON.stringify({
  header: HEADER,
  script: window.mine > 0,
  zone: Intl.DateTimeFormat().resolvedOptions().timeZone,
  locale: [Intl.DateTimeFormat().resolvedOptions().locale, navigator.languages, ASKED].join(" "),
  clock: new Date().getUTCFullYear() === 2001,
  dark: matchMedia('(prefers-color-scheme: dark)').matches,
  width: innerWidth,
  agent: navigator.userAgent,
  stored: localStorage.getItem('stored'),
})</script>"""

seen, lock = [], threading.Lock()
go, told = threading.Event(), threading.Event()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def answer(self, status, body, *headers):
        body = body.encode()
        head = [f"HTTP/1.1 {status} -", f"Content-Length: {len(body)}", "Content-Type: text/html", *headers]
        # In one write: a head on its own waits for the client's ACK.
        self.wfile.write("\r\n".join([*head, "", ""]).encode() + body)

    def do_GET(self):
        path = self.path.partition("?")[0]
        if path == "/log":
            with lock:
                body, seen[:] = json.dumps(seen), []
            return self.answer(200, body)
        if path == "/wait":
            go.wait(30)
            self.answer(200, "")
            return told.set()
        if path == "/go":
            go.set()
            told.wait(30)
            return self.answer(200, "")
        login = self.headers.get("Authorization", "")
        who = base64.b64decode(login.partition(" ")[2]).decode().partition(":")[0] or "nobody"
        if path in ("/page", "/private"):
            agent = self.headers.get("User-Agent", "").split(" ")[0]
            with lock:
                seen.append(f"{self.path} {self.headers.get('X-Mine')} {agent} {who}")
        if path == "/private" and who == "nobody":
            return self.answer(401, "", 'WWW-Authenticate: Basic realm="new tabs"')
        if path == "/frame":
            return self.answer(200, '<a target=_blank href="/page?frame">from the frame</a>')
        if path == "/file":
            return self.answer(200, "a file", 'Content-Disposition: attachment; filename="file.txt"')
        if path == "/":
            return self.answer(200, OPENER)
        page = PAGE.replace("HEADER", json.dumps(self.headers.get("X-Mine"))).replace("ASKED", json.dumps(self.headers.get("Accept-Language")))
        self.answer(200 if path in ("/page", "/private") else 404, page)


if __name__ == "__main__":
    server = Server(("127.0.0.1", 0), Handler)
    print(f"LISTENING http://127.0.0.1:{server.server_address[1]}", flush=True)
    server.serve_forever()
