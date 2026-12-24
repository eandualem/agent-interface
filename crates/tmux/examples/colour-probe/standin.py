"""A stand-in for the two model APIs, on this machine only: one answer with every kind of Markdown, a new file, an edit of it, an end."""
import http.server, json, threading

SAYS = """## What changed

The **counter** starts at `one` now, see [the notes](https://example.com/notes) and *the test*.

- a first point
- a second point with `inline code`

> A quoted line.

| Name | Value |
| --- | --- |
| one | 1 |

```rust
// A comment
fn main() {
    let count: u32 = 42;
    println!("hello {count}");
}
```
"""
# A prompt with these words is answered with an error.
FAIL = "Fail this one"
OLD = 'import os\n\n# A comment\ndef greet(name):\n    count = 1\n    return "hello " + name\n'
NEW = OLD.replace("count = 1", "count = 42").replace('"hello "', '"good day "')
PATCH = '*** Begin Patch\n*** Update File: sample.py\n@@\n def greet(name):\n-    count = 1\n-    return "hello " + name\n+    count = 42\n+    return "good day " + name\n*** End Patch\n'

class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *_): pass
    def do_HEAD(self): self.reply(b"", "text/plain")
    def do_GET(self): self.reply(b'{"data":[],"models":[]}')
    def reply(self, body, kind="application/json", status=200):
        self.send_response(status); self.send_header("Content-Type", kind); self.send_header("Content-Length", str(len(body)))
        self.end_headers(); self.wfile.write(body)
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        try: asked = json.loads(body)
        except ValueError: asked = {}
        if FAIL in body.decode(errors="replace"):
            self.reply(json.dumps({"type": "error", "error": {"type": "invalid_request_error", "message": "A sample error, nothing was changed."}}).encode(), status=400); return
        if self.path.split("?")[0].endswith("/messages"): self.claude(asked)
        elif self.path.split("?")[0].endswith("/responses"): self.codex(asked)
        else: self.reply(b'{"input_tokens":10}')
    def events(self, events):
        self.reply("".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events).encode(), "text/event-stream")
    def claude(self, asked):
        turn = json.dumps(asked.get("messages", [])).count('"tool_result"')
        tools = {t.get("name") for t in asked.get("tools") or []}
        path = self.headers.get("x-probe-dir", "") + "/sample.py"
        blocks = [("text", "Done.")]
        if "Write" in tools and turn == 0: blocks = [("text", SAYS), ("Write", {"file_path": path, "content": OLD})]
        if "Edit" in tools and turn == 1: blocks = [("Edit", {"file_path": path, "old_string": OLD, "new_string": NEW})]
        stop = "end_turn" if blocks[-1][0] == "text" else "tool_use"
        usage = {"input_tokens": 10, "output_tokens": 10}
        if not asked.get("stream"):
            self.reply(json.dumps({"id": "msg_1", "type": "message", "role": "assistant", "model": asked.get("model"), "stop_reason": stop, "stop_sequence": None,
                "usage": usage, "content": [{"type": "text", "text": "Done."}]}).encode()); return
        out = [{"type": "message_start", "message": {"id": f"msg_{turn}", "type": "message", "role": "assistant", "model": asked.get("model"), "content": [],
            "stop_reason": None, "stop_sequence": None, "usage": usage}}]
        for at, (kind, what) in enumerate(blocks):
            text = kind == "text"
            start = {"type": "text", "text": ""} if text else {"type": "tool_use", "id": f"toolu_{turn}{at}", "name": kind, "input": {}}
            delta = {"type": "text_delta", "text": what} if text else {"type": "input_json_delta", "partial_json": json.dumps(what)}
            out += [{"type": "content_block_start", "index": at, "content_block": start}, {"type": "content_block_delta", "index": at, "delta": delta},
                    {"type": "content_block_stop", "index": at}]
        self.events(out + [{"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": None}, "usage": {"output_tokens": 10}}, {"type": "message_stop"}])
    def codex(self, asked):
        text = json.dumps(asked.get("input", [])); names = {t.get("name") for t in asked.get("tools") or []}
        items = [{"type": "message", "role": "assistant", "id": "m1", "content": [{"type": "output_text", "text": "I will change it."}]}]
        if "call_1" not in text:
            shell = f"apply_patch <<'EOF'\n{PATCH}EOF"
            if "apply_patch" in names: items.append({"type": "custom_tool_call", "id": "c1", "call_id": "call_1", "name": "apply_patch", "input": PATCH})
            elif "exec_command" in names: items.append({"type": "function_call", "id": "c1", "call_id": "call_1", "name": "exec_command", "arguments": json.dumps({"cmd": shell})})
            elif names: items.append({"type": "function_call", "id": "c1", "call_id": "call_1", "name": "shell_command" if "shell_command" in names else "shell",
                "arguments": json.dumps({"command": shell if "shell_command" in names else ["bash", "-lc", shell]})})
        else:
            # Codex folds all but the last message away once the turn has ended.
            items = [{"type": "message", "role": "assistant", "id": "m2", "content": [{"type": "output_text", "text": SAYS}]}]
        usage = {"input_tokens": 10, "input_tokens_details": None, "output_tokens": 10, "output_tokens_details": None, "total_tokens": 20}
        self.events([{"type": "response.created", "response": {"id": "r1"}}] + [{"type": "response.output_item.done", "output_index": n, "item": i} for n, i in enumerate(items)]
            + [{"type": "response.completed", "response": {"id": "r1", "usage": usage}}])

def serve():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server.server_port
