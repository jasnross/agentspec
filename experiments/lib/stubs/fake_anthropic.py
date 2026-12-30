"""Stand-in for the Claude Messages API, for agentspec probes.

Usage: fake_anthropic.py <dump-dir> [--tool <name> --input <json>] [--input-tokens <n>]

Stdlib only, and imports nothing from the probe harness. Binds 127.0.0.1 on an ephemeral
port and prints the port on the first stdout line. Every body POSTed to `/v1/messages` is
written verbatim to <dump-dir>/<NNNN>.request.json; any other POST, such as a token count,
is answered and left out. The oracle is the dump, never the reply.

Without `--tool`, every request is answered with a streamed `<summary>ok</summary>`, which
serves both as a turn's reply and as a compaction's summary. With it, a main-thread request
that offers <name> and holds no tool result is answered with one streamed call to <name>,
whose input is <json>; every other request, a subagent's included, gets the text.

Every reply says its request held <n> input tokens, 1 by default. Claude Code compacts a
session by itself when that number nears its limit. Every reply has a message ID of its own,
because Claude Code reads replies that share one as a single message, and then finds nothing
to summarize.
"""

import argparse
import itertools
import json
import uuid
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any


def _events(
    body: dict[str, Any],
    block: dict[str, Any],
    delta: dict[str, Any],
    stop: str,
    input_tokens: int,
) -> Iterator[tuple[str, dict[str, Any]]]:
    message = {
        "id": f"msg_{uuid.uuid4().hex}",
        "type": "message",
        "role": "assistant",
        "model": body.get("model", ""),
        "content": [],
        "stop_reason": None,
        "stop_sequence": None,
        "usage": {"input_tokens": input_tokens, "output_tokens": 1},
    }
    yield "message_start", {"message": message}
    yield "content_block_start", {"index": 0, "content_block": block}
    yield "content_block_delta", {"index": 0, "delta": delta}
    yield "content_block_stop", {"index": 0}
    yield (
        "message_delta",
        {"delta": {"stop_reason": stop, "stop_sequence": None}, "usage": {"output_tokens": 1}},
    )
    yield "message_stop", {}


def main() -> None:
    parser = argparse.ArgumentParser(prog="fake_anthropic.py")
    parser.add_argument("dump", type=Path)
    parser.add_argument("--tool")
    parser.add_argument("--input", type=json.loads)
    parser.add_argument("--input-tokens", type=int, default=1)
    args = parser.parse_args()
    if (args.tool is None) != (args.input is None):
        parser.error("--tool and --input are given together or not at all")
    counter = itertools.count()

    def wants_call(body: dict[str, Any]) -> bool:
        offered = {tool.get("name") for tool in body.get("tools") or []}
        subagent = "cc_is_subagent=true" in json.dumps(body.get("system"))
        answered = '"tool_result"' in json.dumps(body.get("messages"))
        return args.tool in offered and not subagent and not answered

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *log_args: Any) -> None:
            pass

        def do_GET(self) -> None:
            self._json({})

        def do_POST(self) -> None:
            raw = self.rfile.read(int(self.headers.get("Content-Length", "0")))
            if self.path.partition("?")[0] != "/v1/messages":
                self._json({"input_tokens": 1})
                return
            (args.dump / f"{next(counter):04d}.request.json").write_bytes(raw)
            body = json.loads(raw)
            if args.tool is not None and wants_call(body):
                block = {"type": "tool_use", "id": "toolu_1", "name": args.tool, "input": {}}
                delta = {"type": "input_json_delta", "partial_json": json.dumps(args.input)}
                stop = "tool_use"
            else:
                block = {"type": "text", "text": ""}
                delta = {"type": "text_delta", "text": "<summary>ok</summary>"}
                stop = "end_turn"
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            for name, data in _events(body, block, delta, stop, args.input_tokens):
                event = json.dumps({"type": name, **data})
                self.wfile.write(f"event: {name}\ndata: {event}\n\n".encode())

        def _json(self, value: dict[str, Any]) -> None:
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(json.dumps(value).encode())

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    print(server.server_address[1], flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
