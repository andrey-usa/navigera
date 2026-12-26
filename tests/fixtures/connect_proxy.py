"""An HTTP proxy as a company has one: it tunnels with CONNECT, and fetches
http:// addresses.

    python3 connect_proxy.py <log file> [<user:password>] [--names-are-here]

Listens on 127.0.0.1 on a free port and prints it on one line. With
credentials, a request without the matching `Proxy-Authorization: Basic`
gets 407. Each tunnel it opens is appended to the log as
`CONNECT <host:port>`, each request as `GET <address>`. With
`--names-are-here` every name is this computer: `shop.test` is a site that
only the proxy finds. It refuses to go to `forbidden.test`.
"""

import asyncio
import base64
import sys


async def pipe(reader, writer):
    try:
        while True:
            data = await reader.read(65536)
            if not data:
                break
            writer.write(data)
            await writer.drain()
    except ConnectionError:
        pass
    finally:
        writer.close()


async def main():
    here = "--names-are-here" in sys.argv
    args = [a for a in sys.argv[1:] if a != "--names-are-here"]
    log = args[0]
    want = None
    if len(args) > 1:
        want = "Basic " + base64.b64encode(args[1].encode()).decode()

    async def handle(reader, writer):
        try:
            head = await reader.readuntil(b"\r\n\r\n")
        except (asyncio.IncompleteReadError, ConnectionError):
            writer.close()
            return
        lines = head.decode("latin-1").split("\r\n")
        method, target, _ = lines[0].split(" ", 2)
        headers = {}
        for line in lines[1:]:
            if ":" in line:
                k, v = line.split(":", 1)
                headers[k.strip().lower()] = v.strip()
        if want and headers.get("proxy-authorization") != want:
            writer.write(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"proxy\"\r\n\r\n")
            writer.close()
            return
        first = b""
        site = target
        if method != "CONNECT":
            # One request, or several for the same site: the first line is
            # made the site's own, the rest goes on as it came.
            site, _, path = target.removeprefix("http://").partition("/")
            first = b"\r\n".join([f"{method} /{path} HTTP/1.1".encode()] + [l.encode("latin-1") for l in lines[1:]])
            if ":" not in site:
                site += ":80"
        host, port = site.rsplit(":", 1)
        if host == "forbidden.test":
            writer.write(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 9\r\n\r\nnot there")
            writer.close()
            return
        try:
            host = "127.0.0.1" if here else host.strip("[]")
            inner_reader, inner_writer = await asyncio.open_connection(host, int(port))
        except OSError:
            writer.write(b"HTTP/1.1 502 Bad Gateway\r\n\r\n")
            writer.close()
            return
        with open(log, "a") as f:
            f.write(f"{method} {target}\n")
        if method == "CONNECT":
            writer.write(b"HTTP/1.1 200 Connection established\r\n\r\n")
            await writer.drain()
        inner_writer.write(first)
        await asyncio.gather(pipe(reader, inner_writer), pipe(inner_reader, writer))

    server = await asyncio.start_server(handle, "127.0.0.1", 0)
    print(server.sockets[0].getsockname()[1], flush=True)
    async with server:
        await server.serve_forever()


asyncio.run(main())
