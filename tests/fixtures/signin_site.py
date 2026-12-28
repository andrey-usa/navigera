#!/usr/bin/env python3
"""A site that asks for a name and a password (HTTP authentication) before it
shows a page. Its users are `ada` and `bob`; what is under /digest asks for
Digest, the rest for Basic. Under /digest/new no two questions are the same.

/               who is signed in, and what its script hears from /api;
                a link to /two that opens a new tab
/two            the same page, one address further
/api            {"user": …}
/empty          the question, and nothing to show to who can't answer
/to?<url>       a redirect
/open?<html>    a page for everyone, with that body
/slow           a page for everyone, 1.5 s later
/late/<ms>/…    asks after so many milliseconds
/log            who came as whom, `<host> <path> <user>` each, then forgotten
                (with `HEAD` or `POST` before the path)

One port, two sites: 127.0.0.1 and localhost.
"""

import base64
import hashlib
import json
import re
import sys
import time
from http.server import BaseHTTPRequestHandler
from urllib.parse import unquote, urlparse

import local_server

USERS = {"ada": "l@ve:1/2", "bob": "pw-of-bob"}
LOG = []


def md5(*parts):
    return hashlib.md5(":".join(parts).encode()).hexdigest()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def send(self, status, body="", kind="text/html", headers=()):
        data = body.encode()
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("Access-Control-Allow-Origin", "*")
        for name, value in headers:
            self.send_header(name, value)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(data)

    def user(self):
        """`ada`, `ada (digest)`, `wrong`, or `none`."""
        kind, _, rest = (self.headers.get("Authorization") or "none").partition(" ")
        if kind == "Basic":
            user, _, password = base64.b64decode(rest).decode("utf-8", "replace").partition(":")
            return user if USERS.get(user) == password else "wrong"
        if kind == "Digest":
            said = {k: a or b for k, a, b in re.findall(r'(\w+)=(?:"([^"]*)"|([^\s,]+))', rest)}
            user = said.get("username", "")
            secret = md5(user, "digest", USERS.get(user, ""))
            wanted = md5(secret, said["nonce"], said["nc"], said["cnonce"], "auth", md5(self.command, said["uri"]))
            return f"{user} (digest)" if wanted == said["response"] else "wrong"
        return "none"

    def do_GET(self):
        u = urlparse(self.path)
        if u.path == "/log":
            seen = json.dumps(LOG)
            LOG.clear()
            return self.send(200, seen, "application/json")
        if u.path == "/favicon.ico":
            return self.send(404)
        user = self.user()
        method = "" if self.command == "GET" else f"{self.command} "
        LOG.append(f"{self.headers['Host'].split(':')[0]} {method}{u.path} {user}")
        if u.path == "/open":
            return self.send(200, f"<title>Open</title>{unquote(u.query)}")
        if u.path == "/slow":
            time.sleep(1.5)
            return self.send(200, "slow")
        if late := re.match(r"/late/(\d+)/", u.path):
            time.sleep(int(late[1]) / 1000)
        digest = u.path.startswith("/digest")
        if user in ("none", "wrong") or digest != user.endswith("(digest)"):
            nonce = f"{time.time_ns():x}" if u.path.startswith("/digest/new") else "7f3a"
            ask = 'Basic realm="staging"'
            if digest:
                ask = f'Digest realm="digest", qop="auth", nonce="{nonce}", algorithm=MD5'
            page = "" if u.path == "/empty" else "<title>401</title><h1>Sign in first</h1>"
            return self.send(401, page, headers=[("WWW-Authenticate", ask)])
        if u.path == "/to":
            return self.send(302, headers=[("Location", u.query)])
        if u.path.endswith("/api"):
            return self.send(200, json.dumps({"user": user}), "application/json")
        self.send(200, f"""<title>Hello {user}</title><h1>Hello {user}</h1><p id=api>asking</p>
<a href=/two target=_blank>In a new tab</a>
<script>
fetch("{"/digest" if digest else ""}/api").then((r) => r.json()).then((r) => api.textContent = "the page is " + r.user)
  .catch((e) => api.textContent = String(e));
</script>""")


    do_HEAD = do_GET

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length") or 0))
        self.do_GET()


class Server(local_server.Server):
    daemon_threads = True

    def handle_error(self, request, client_address):
        """A browser that closes a connection is no news."""


if __name__ == "__main__":
    server = Server(("127.0.0.1", int(sys.argv[1]) if len(sys.argv) > 1 else 0), Handler)
    print(f"LISTENING http://127.0.0.1:{server.server_address[1]}", flush=True)
    server.serve_forever()
