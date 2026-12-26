"""A relay in front of a DevTools port that brings rare moments about.

usage: devtools_relay.py <port>

Prints LISTENING http://127.0.0.1:<port> and passes on every DevTools
message, and on request makes one of these happen:

/refuse  the next read of the page's address and title is refused, with what
         Chrome says when the page is just being replaced
/refused says how many it has refused
/lag     what Chrome says of the answers to a page's requests comes 60 ms
         late, as it can on a slow machine
/far<dir> the browser is on another machine from now on: each path it is given
         or tells of is one on that machine's disk, which is <dir> here
"""

import json
import queue
import socket
import sys
import threading
import time

BROWSER = int(sys.argv[1])
ANSWERS = tuple(b'{"method":"Network.%s' % name for name in (b"response", b"data", b"loading"))
state = {"armed": 0, "refused": 0, "lag": 0, "far": ""}
PATHS = (b"DOM.setFileInputFiles", b"Browser.setDownloadBehavior")


def take(sock, n):
    data = b""
    while len(data) < n:
        part = sock.recv(n - len(data))
        if not part:
            raise ConnectionError
        data += part
    return data


def frame(sock):
    """One WebSocket frame: its bytes as they came, and its payload."""
    raw = take(sock, 2)
    size = raw[1] & 127
    if size > 125:
        raw += take(sock, 2 if size == 126 else 8)
        size = int.from_bytes(raw[2:], "big")
    mask = take(sock, 4) if raw[1] & 128 else b""
    data = take(sock, size)
    return raw + mask + data, mask, data


def masked(mask, data):
    """The payload with its mask put on, or taken off."""
    key = (mask * (len(data) // 4 + 1))[: len(data)]
    return (int.from_bytes(data, "big") ^ int.from_bytes(key, "big")).to_bytes(len(data), "big")


def framed(data, mask=b""):
    """One frame that holds `data`."""
    size, bit = len(data), 128 if mask else 0
    length = bytes([bit | size]) if size < 126 else bytes([bit | 126]) + size.to_bytes(2, "big")
    return b"\x81" + length + mask + (masked(mask, data) if mask else data)


def on_its_disk(raw, mask, data):
    """The client's message, with the paths in it on the far machine's disk."""
    if not state["far"] or len(data) > 60_000:
        return raw
    text = masked(mask, data)
    if not any(name in text for name in PATHS):
        return raw
    ask = json.loads(text)
    params = ask["params"]
    if "files" in params:
        params["files"] = [state["far"] + path for path in params["files"]]
    if "downloadPath" in params:
        params["downloadPath"] = state["far"] + params["downloadPath"]
    return framed(json.dumps(ask).encode(), mask)


def refusal(mask, data):
    """The browser's answer in its place, for a read that is refused."""
    if not state["armed"] or len(data) > 1_000_000:
        return None
    text = masked(mask, data)
    if b"[location.href, document.title" not in text:
        return None
    ask = json.loads(text)
    # Not one that a look at the page makes along with its own.
    if not ask["params"]["expression"].startswith("(() => { const __r = ((() => { let s = null;"):
        return None
    state["armed"] -= 1
    state["refused"] += 1
    error = {"code": -32000, "message": "Cannot find default execution context"}
    answer = json.dumps({"id": ask["id"], "sessionId": ask["sessionId"], "error": error}).encode()
    return framed(answer)


def serve(client):
    head = b""
    while b"\r\n\r\n" not in head:
        head += take(client, 1)
    if b"Upgrade: websocket" not in head:
        if head.startswith(b"GET /refuse "):
            state["armed"] += 1
        if head.startswith(b"GET /lag "):
            state["lag"] = 0.06
        if head.startswith(b"GET /far"):
            state["far"] = head.split()[1].decode()[len("/far"):]
        said = str(state["refused"]).encode()
        client.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\nConnection: close\r\n\r\n%s" % (len(said), said))
        return client.close()
    browser = socket.create_connection(("127.0.0.1", BROWSER))
    browser.sendall(head)
    answer = b""
    while b"\r\n\r\n" not in answer:
        answer += take(browser, 1)
    client.sendall(answer)
    turn = threading.Lock()
    late = queue.Queue()

    def send(raw):
        with turn:
            client.sendall(raw)

    def back():
        while True:
            raw, _, data = frame(browser)
            if state["far"] and b'"filePath":"' in data:
                raw = framed(data.replace(b'"filePath":"' + state["far"].encode(), b'"filePath":"'))
            if state["lag"] and data.startswith(ANSWERS):
                late.put((time.monotonic() + state["lag"], raw))
            else:
                send(raw)

    def lag():
        while True:
            due, raw = late.get()
            time.sleep(max(0, due - time.monotonic()))
            send(raw)

    for run in (back, lag):
        threading.Thread(target=quiet, args=(run,), daemon=True).start()
    while True:
        raw, mask, data = frame(client)
        refused = refusal(mask, data)
        if refused is None:
            browser.sendall(on_its_disk(raw, mask, data))
        else:
            send(refused)


def quiet(run, *args):
    try:
        run(*args)
    except OSError:
        pass


listener = socket.create_server(("127.0.0.1", 0))
print(f"LISTENING http://127.0.0.1:{listener.getsockname()[1]}", flush=True)
while True:
    threading.Thread(target=quiet, args=(serve, listener.accept()[0]), daemon=True).start()
