"""A relay in front of a DevTools port that refuses a read when told to.

usage: refusing_relay.py <port>

Prints LISTENING http://127.0.0.1:<port> and passes on every DevTools
message. After `GET /refuse` it answers the next read of the page's address
and title itself, with what Chrome says when the page is just being
replaced. `GET /refused` says how many it has refused.
"""

import json
import socket
import sys
import threading

BROWSER = int(sys.argv[1])
state = {"armed": 0, "refused": 0}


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


def refusal(mask, data):
    """The browser's answer in its place, for a read that is refused."""
    if not state["armed"] or len(data) > 1_000_000:
        return None
    key = (mask * (len(data) // 4 + 1))[: len(data)]
    text = (int.from_bytes(data, "big") ^ int.from_bytes(key, "big")).to_bytes(len(data), "big")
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
    return b"\x81\x7e" + len(answer).to_bytes(2, "big") + answer


def serve(client):
    head = b""
    while b"\r\n\r\n" not in head:
        head += take(client, 1)
    if b"Upgrade: websocket" not in head:
        if head.startswith(b"GET /refuse "):
            state["armed"] += 1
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

    def back():
        while True:
            raw, _, _ = frame(browser)
            with turn:
                client.sendall(raw)

    threading.Thread(target=quiet, args=(back,), daemon=True).start()
    while True:
        raw, mask, data = frame(client)
        refused = refusal(mask, data)
        if refused is None:
            browser.sendall(raw)
        else:
            with turn:
                client.sendall(refused)


def quiet(run, *args):
    try:
        run(*args)
    except OSError:
        pass


listener = socket.create_server(("127.0.0.1", 0))
print(f"LISTENING http://127.0.0.1:{listener.getsockname()[1]}", flush=True)
while True:
    threading.Thread(target=quiet, args=(serve, listener.accept()[0]), daemon=True).start()
