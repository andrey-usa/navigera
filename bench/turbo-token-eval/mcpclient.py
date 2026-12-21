import json, subprocess, threading, time

class MCP:
    def __init__(self, cmd, env=None, cwd=None):
        self.p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, text=True, bufsize=1, env=env, cwd=cwd)
        self.id = 0
        self.stderr_lines = []
        threading.Thread(target=self._drain, daemon=True).start()
    def _drain(self):
        for line in self.p.stderr:
            self.stderr_lines.append(line.rstrip())
    def _send(self, obj):
        self.p.stdin.write(json.dumps(obj) + "\n"); self.p.stdin.flush()
    def request(self, method, params=None, timeout=60):
        self.id += 1; rid = self.id
        self._send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params or {}})
        t0 = time.time()
        while True:
            line = self.p.stdout.readline()
            if not line:
                raise RuntimeError(f"EOF waiting {method}; stderr={self.stderr_lines[-5:]}")
            try: msg = json.loads(line)
            except Exception: continue
            if msg.get("id") == rid:
                return msg, (time.time() - t0) * 1000
            if time.time() - t0 > timeout:
                raise TimeoutError(method)
    def notify(self, method, params=None):
        self._send({"jsonrpc": "2.0", "method": method, "params": params or {}})
    def initialize(self):
        msg, ms = self.request("initialize", {"protocolVersion": "2024-11-05", "capabilities": {},
                                              "clientInfo": {"name": "bench", "version": "1"}})
        self.notify("notifications/initialized")
        return msg.get("result", {}), ms
    def tools(self):
        msg, _ = self.request("tools/list")
        return msg["result"]["tools"]
    def call(self, name, args=None):
        msg, ms = self.request("tools/call", {"name": name, "arguments": args or {}})
        res = msg.get("result") or {}
        texts = [c.get("text", "") for c in res.get("content", []) if c.get("type") == "text"]
        return {"text": "\n".join(texts), "isError": res.get("isError", False),
                "raw": res, "ms": ms}
    def close(self):
        try:
            self.p.stdin.close(); self.p.wait(timeout=5)
        except Exception:
            self.p.kill()
