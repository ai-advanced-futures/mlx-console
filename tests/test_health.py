"""The health check follows the runtime of the model."""

import threading
from http.server import BaseHTTPRequestHandler, HTTPServer

from mlx_console.health import HEALTH_DEADLINE, check_health, health_url


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):  # noqa: N802 - the name comes from BaseHTTPRequestHandler
        if self.path in ("/health", "/v1/models"):
            self.send_response(200)
            self.send_header("Content-Length", "2")
            self.end_headers()
            self.wfile.write(b"{}")
        else:
            self.send_response(404)
            self.end_headers()

    def log_message(self, *args):
        pass


def test_each_runtime_has_its_own_health_path():
    assert health_url("clef", 8001) == "http://127.0.0.1:8001/health"
    assert health_url("mlx-lm", 8003) == "http://127.0.0.1:8003/v1/models"


def test_a_live_endpoint_answers_and_a_closed_port_does_not():
    server = HTTPServer(("127.0.0.1", 0), Handler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        assert check_health(f"http://127.0.0.1:{port}/health") is True
        assert check_health(f"http://127.0.0.1:{port}/nothing") is False
    finally:
        server.shutdown()
        server.server_close()
    assert check_health(f"http://127.0.0.1:{port}/health", timeout=1.0) is False


def test_the_deadline_is_three_hundred_seconds():
    assert HEALTH_DEADLINE == 300.0
