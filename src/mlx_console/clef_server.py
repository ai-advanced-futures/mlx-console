"""Serve Clef over HTTP: many connections at once, one model call at a time.

The snapshot's `clef_mlx.py serve` runs each call under a lock. Calls that wait
behind the lock cannot be seen, the model still runs for a client that has
gone, and the late write prints a BrokenPipeError traceback. This server keeps
the model code of the snapshot and replaces only the HTTP part:

- The threaded server reads every connection at the same time.
- One worker thread takes the calls from a FIFO queue, so the model never runs
  from two threads at once.
- The worker skips a call when its client has closed the connection.
- A write to a closed connection logs one short line, without a traceback.
- Each call logs one line: status, outcome, wait time, model time, body size,
  and queue depth. It never logs the request text or the answer text.

Batching is not done: the model takes one sequence for each forward pass.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import queue
import socket
import sys
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import ModuleType
from typing import Any

from .runtimes import HEALTH_PATHS, HOST

PATH = "/v1/systemone"
LISTEN_QUEUE = 1024  # macOS limits this to kern.ipc.somaxconn


def log(message: str) -> None:
    """One line on stderr, with the same time format as the access log."""
    print(f"{time.strftime('%d/%b/%Y %H:%M:%S')} {message}", file=sys.stderr, flush=True)


def client_gone(sock: socket.socket) -> bool:
    """True when the client has closed its side of the connection.

    The server has read the whole body, so the client sends nothing more. A
    readable socket then means end of file (an empty peek) or a reset.
    """
    try:
        return sock.recv(1, socket.MSG_PEEK | socket.MSG_DONTWAIT) == b""
    except BlockingIOError:
        return False  # no data and no end of file: the client still waits
    except OSError:
        return True


@dataclass
class Call:
    request: dict[str, Any]
    truncate: bool
    connection: socket.socket
    queued_at: float = field(default_factory=time.perf_counter)
    done: threading.Event = field(default_factory=threading.Event)
    status: int = 0
    body: dict[str, Any] | None = None
    wait_s: float = 0.0
    model_s: float = 0.0
    skipped: bool = False


class Worker:
    """Run the calls from the queue one at a time, in arrival order."""

    def __init__(self, answer: Callable[[dict[str, Any], bool], dict[str, Any]], too_long: type[Exception]):
        self._answer = answer
        self._too_long = too_long
        self._calls: queue.Queue[Call] = queue.Queue()
        self._pending = 0  # calls in the queue plus the call that runs now
        self._pending_lock = threading.Lock()
        threading.Thread(target=self._run, name="clef-worker", daemon=True).start()

    def submit(self, call: Call) -> int:
        """Queue the call. Returns the number of calls ahead of it."""
        with self._pending_lock:
            ahead = self._pending
            self._pending += 1
        self._calls.put(call)
        return ahead

    def _run(self) -> None:
        while True:
            call = self._calls.get()
            try:
                self._handle(call)
            finally:
                with self._pending_lock:
                    self._pending -= 1
                call.done.set()

    def _handle(self, call: Call) -> None:
        started = time.perf_counter()
        call.wait_s = started - call.queued_at
        if client_gone(call.connection):
            call.skipped = True
            return
        try:
            call.body = self._answer(call.request, call.truncate)
            call.status = 200
            call.model_s = time.perf_counter() - started
            call.body["usage"]["latency_ms"] = round(call.model_s * 1000, 1)
            return
        except self._too_long as error:
            call.status, call.body = 413, _error_body(f"maximum context length exceeded: {error}")
        except (ValueError, KeyError, TypeError) as error:
            call.status, call.body = 400, _error_body(str(error))
        except Exception as error:  # noqa: BLE001 - report, keep serving
            call.status, call.body = 500, _error_body(f"{type(error).__name__}: {error}")
        call.model_s = time.perf_counter() - started


def _call_line(status: int | str, outcome: str, body_bytes: int, wait_s: float, model_s: float, ahead: int) -> None:
    log(f"POST {PATH} status={status} outcome={outcome} wait_s={wait_s:.1f} model_s={model_s:.1f} "
        f"body_bytes={body_bytes} queue={ahead}")


def _error_body(message: str) -> dict[str, Any]:
    return {"error": {"message": message}}


def make_server(
    address: tuple[str, int],
    answer: Callable[[dict[str, Any], bool], dict[str, Any]],
    *,
    served_name: str,
    too_long: type[Exception] = OverflowError,
    decode_image: Callable[[Any], Any] = lambda item: item,
    max_body_mb: int = 64,
    default_truncate: bool = True,
    quiet: bool = False,
) -> ThreadingHTTPServer:
    """A server that answers POST /v1/systemone through one worker queue."""
    worker = Worker(answer, too_long)
    max_body = max_body_mb * 1024 * 1024

    class Handler(BaseHTTPRequestHandler):
        server_version = "clef-mlx"

        def _send(self, status: int, body: dict[str, Any]) -> bool:
            """Write the answer. False when the client has closed the connection."""
            data = json.dumps(body, ensure_ascii=False).encode()
            try:
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)
                self.wfile.flush()
                return True
            except OSError:  # BrokenPipeError, ConnectionResetError, and macOS EPROTOTYPE
                self.close_connection = True
                return False

        def _reply(self, status: int, body: dict[str, Any], body_bytes: int,
                   wait_s: float = 0.0, model_s: float = 0.0, ahead: int = 0) -> None:
            """Write the answer of a call to PATH, then log its one line."""
            outcome = "sent" if self._send(status, body) else "client_gone_before_write"
            _call_line(status, outcome, body_bytes, wait_s, model_s, ahead)

        def do_GET(self):
            if self.path == HEALTH_PATHS["clef"]:
                self._send(200, {"status": "ok", "model": served_name})
            elif self.path == "/v1/models":
                self._send(200, {"object": "list", "data": [{"id": served_name, "object": "model"}]})
            else:
                self._send(404, _error_body(f"not found: {self.path}"))

        def do_POST(self):
            if self.path != PATH:
                return self._send(404, _error_body(f"not found: {self.path}"))
            length = int(self.headers.get("Content-Length") or 0)
            if length > max_body:
                return self._reply(413, _error_body(f"request body larger than {max_body_mb} MB"), length)
            try:
                request = json.loads(self.rfile.read(length))
                if not isinstance(request, dict):
                    raise ValueError("request body must be a JSON object")
                if request.get("videos"):
                    raise ValueError("videos are not supported over HTTP; use clef_mlx.py from Python")
                request.setdefault("model", served_name)
                if request.get("images"):
                    request["images"] = [decode_image(item) for item in request["images"]]
                truncate = bool(request.pop("truncate", default_truncate))
            except (json.JSONDecodeError, ValueError, OSError) as error:
                return self._reply(400, _error_body(str(error)), length)
            call = Call(request, truncate, self.connection)
            ahead = worker.submit(call)
            call.done.wait()
            if call.skipped:
                self.close_connection = True
                return _call_line("-", "client_gone_before_model", length, call.wait_s, 0.0, ahead)
            self._reply(call.status, call.body, length, call.wait_s, call.model_s, ahead)

        def log_message(self, fmt, *fmt_args):
            # Calls to PATH get their own line from _call_line.
            if not quiet and not (self.command == "POST" and self.path == PATH):
                super().log_message(fmt, *fmt_args)

    return _Server(address, Handler)


class _Server(ThreadingHTTPServer):
    # The default listen queue holds 5 connections. A burst of parallel calls
    # then gets refused connections before the accept loop reads them.
    request_queue_size = LISTEN_QUEUE


# The names this server takes from the snapshot's clef_mlx.py. Two are private,
# so a new snapshot revision can break them; the check names the gap at start.
CLEF_NAMES = ("load", "ContextTooLong", "_decode_image", "_model_name")


def load_clef_module(snapshot: Path) -> ModuleType:
    """Import `clef_mlx.py` from the model snapshot."""
    spec = importlib.util.spec_from_file_location("clef_mlx", snapshot / "clef_mlx.py")
    if spec is None or spec.loader is None:
        raise ImportError(f"no clef_mlx.py in {snapshot}")
    module = importlib.util.module_from_spec(spec)
    sys.modules["clef_mlx"] = module  # its dataclasses look up their module by name
    spec.loader.exec_module(module)
    missing = [name for name in CLEF_NAMES if not hasattr(module, name)]
    if missing:
        raise ImportError(f"{snapshot / 'clef_mlx.py'} has no {', '.join(missing)}; this server needs them")
    return module


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(prog="clef_server", description="Serve Clef with a call queue.")
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("serve", help="serve POST /v1/systemone over HTTP")
    p.add_argument("--model", required=True, help="the model snapshot folder")
    p.add_argument("--name", help="model name echoed in responses (default: the model folder name)")
    p.add_argument("--host", default=HOST)
    p.add_argument("--port", type=int, default=8000)
    p.add_argument("--max-length", type=int, default=16384, help="prompt token limit (default 16384)")
    p.add_argument("--no-truncate", action="store_true", help="refuse over-length inputs")
    p.add_argument("--max-body-mb", type=int, default=64)
    p.add_argument("--quiet", action="store_true", help="no access log for GET calls")
    args = parser.parse_args(argv)

    clef = load_clef_module(Path(args.model))
    model = clef.load(args.model)
    served_name = args.name or clef._model_name(args.model)
    model.systemone({"model": served_name, "state": "warmup",
                     "questions": {"w": {"type": "noul", "instructions": "Is this a warmup?"}}})

    def answer(request: dict[str, Any], truncate: bool) -> dict[str, Any]:
        return model.systemone(request, max_length=args.max_length, truncate=truncate)

    server = make_server(
        (args.host, args.port),
        answer,
        served_name=served_name,
        too_long=clef.ContextTooLong,
        decode_image=clef._decode_image,
        max_body_mb=args.max_body_mb,
        default_truncate=not args.no_truncate,
        quiet=args.quiet,
    )
    print(f"Serving {served_name} on http://{args.host}:{args.port}{PATH} with a call queue "
          f"(truncate={'off' if args.no_truncate else 'on'}, max_length={args.max_length})", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
