"""The Clef server reads calls in parallel and runs the model for one at a time."""

import http.client
import json
import socket
import threading
import time
from concurrent.futures import ThreadPoolExecutor

import pytest

from mlx_console.clef_server import client_gone, make_server
from mlx_console.runtimes import HEALTH_PATHS

SECRET = "secret-state-text"


class FakeModel:
    """Sleeps for each call and records how many calls run at the same time."""

    def __init__(self, seconds=0.2):
        self.seconds = seconds
        self.running = 0
        self.most_at_once = 0
        self.states = []
        self._lock = threading.Lock()

    def __call__(self, request, truncate):
        with self._lock:
            self.running += 1
            self.most_at_once = max(self.most_at_once, self.running)
        time.sleep(self.seconds)
        with self._lock:
            self.running -= 1
            self.states.append(request["state"])
        return {"model": request["model"], "answers": {"q": {"answer": "noul_answer"}},
                "usage": {"input_tokens": 3, "output_tokens": 0}}


@pytest.fixture
def serve():
    servers = []

    def start(model, **kw):
        server = make_server(("127.0.0.1", 0), model, served_name="clef-test", **kw)
        threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.01}, daemon=True).start()
        servers.append(server)
        return server.server_address[1]

    yield start
    for server in servers:
        server.shutdown()
        server.server_close()


def body(state):
    return json.dumps({"state": state, "questions": {"q": {"type": "noul", "instructions": "?"}}}).encode()


def raw_request(data):
    return (b"POST /v1/systemone HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\n"
            + f"Content-Length: {len(data)}\r\n\r\n".encode() + data)


def post(port, state, timeout=10):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    conn.request("POST", "/v1/systemone", body(state), {"Content-Type": "application/json"})
    response = conn.getresponse()
    return response.status, json.loads(response.read())


def raw_post_then_close(port, state):
    """Send a full call and close the socket at once, as a client after its timeout."""
    sock = socket.create_connection(("127.0.0.1", port))
    sock.sendall(raw_request(body(state)))
    sock.close()


def test_six_parallel_calls_all_get_200_and_never_run_the_model_at_once(serve):
    model = FakeModel(seconds=0.05)
    port = serve(model)
    with ThreadPoolExecutor(6) as pool:
        results = list(pool.map(lambda i: post(port, "x" * 80_000 + str(i)), range(6)))
    assert [status for status, _ in results] == [200] * 6
    assert model.most_at_once == 1
    assert all("latency_ms" in body["usage"] for _, body in results)


def test_a_call_whose_client_left_while_queued_is_not_run(serve, capsys, wait_for):
    model = FakeModel(seconds=0.5)
    port = serve(model)
    with ThreadPoolExecutor(1) as pool:
        first = pool.submit(post, port, "first")
        time.sleep(0.1)  # the first call is now in the model
        raw_post_then_close(port, "gone")
        assert first.result()[0] == 200
    err = []
    assert wait_for(lambda: err.append(capsys.readouterr().err) or "client_gone_before_model" in "".join(err), 3)
    err = "".join(err)
    assert model.states == ["first"]
    assert "Traceback" not in err


def test_a_closed_connection_at_write_time_logs_one_line_without_a_traceback(serve, capsys, wait_for):
    port = serve(FakeModel(seconds=0.3))
    sock = socket.create_connection(("127.0.0.1", port))
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, b"\x01\x00\x00\x00\x00\x00\x00\x00")
    sock.sendall(raw_request(body("s")))
    time.sleep(0.1)  # the model runs now; the check before the call has passed
    sock.close()  # SO_LINGER 0 sends a reset
    err = []
    assert wait_for(lambda: err.append(capsys.readouterr().err) or "outcome=" in "".join(err), 3)
    err = "".join(err)
    assert "outcome=client_gone_before_write" in err or "outcome=sent" in err
    assert "Traceback" not in err
    assert "BrokenPipeError" not in err


def test_each_call_logs_wait_model_size_and_queue_but_no_text(serve, capsys):
    port = serve(FakeModel(seconds=0.05))
    with ThreadPoolExecutor(3) as pool:
        list(pool.map(lambda i: post(port, SECRET), range(3)))
    lines = [line for line in capsys.readouterr().err.splitlines() if "POST /v1/systemone" in line]
    assert len(lines) == 3
    for line in lines:
        for key in ("status=200", "outcome=sent", "wait_s=", "model_s=", "body_bytes=", "queue="):
            assert key in line
        assert SECRET not in line and "noul_answer" not in line
    assert {line.split("queue=")[1] for line in lines} == {"0", "1", "2"}


def test_errors_of_the_model_keep_their_status(serve):
    class TooLong(Exception):
        pass

    def answer(request, truncate):
        if request["state"] == "long":
            raise TooLong("16385 > 16384")
        raise ValueError("bad question")

    port = serve(answer, too_long=TooLong)
    assert post(port, "long")[0] == 413
    assert post(port, "other")[0] == 400


def test_health_answers_while_a_call_runs(serve):
    port = serve(FakeModel(seconds=0.3))
    with ThreadPoolExecutor(1) as pool:
        pool.submit(post, port, "busy")
        time.sleep(0.1)
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=0.5)
        conn.request("GET", HEALTH_PATHS["clef"])
        assert conn.getresponse().status == 200


def test_a_burst_of_100_connections_is_not_refused(serve):
    port = serve(FakeModel(seconds=0))
    gate = threading.Barrier(100)

    def one(i):
        gate.wait()
        return post(port, f"burst {i}", timeout=30)[0]

    with ThreadPoolExecutor(100) as pool:
        statuses = list(pool.map(one, range(100)))
    assert statuses == [200] * 100


def test_client_gone_tells_an_open_socket_from_a_closed_one():
    left, right = socket.socketpair()
    assert client_gone(right) is False
    left.close()
    assert client_gone(right) is True
    right.close()
