"""Runs one System 1 model and answers POST /v1/systemone, one call at a time.

mlx-console starts this program on a private port. It puts the calls in a line,
checks their size, and counts them, so this file only loads the model and asks it.
"""

import argparse
import base64
import contextlib
import importlib.util
import io
import json
import pathlib
import signal
import sys
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer

MAX_TOKENS = 16384
MEDIA_TIME = 30  # seconds for all images of one call


class TooLong(Exception):
    pass


class OwnProgram:
    """A model folder that contains the program that runs the model: clef_mlx.py."""

    def __init__(self, folder):
        spec = importlib.util.spec_from_file_location("clef_mlx", folder / "clef_mlx.py")
        self.program = importlib.util.module_from_spec(spec)
        sys.modules["clef_mlx"] = self.program  # its dataclasses look here for their module
        spec.loader.exec_module(self.program)
        self.model = self.program.load(folder)

    def answer(self, request, truncate):
        read = getattr(self.program, "_remote_media", None)
        with download():
            if read:  # this program also takes sound and video
                for kind in ("images", "audio", "videos"):
                    if request.get(kind):
                        request[kind] = read(request[kind], kind)
            else:
                refuse_media(request, "audio", "videos")
                request["images"] = [picture(item) for item in request.get("images") or ()]
        try:
            return self.model.systemone(request, max_length=MAX_TOKENS, truncate=truncate)
        except self.program.ContextTooLong as error:
            raise TooLong(str(error)) from error


class DecisionModel:
    """A model that mlx-vlm runs with its shared decision API."""

    def __init__(self, folder):
        from mlx_vlm.decision import predict
        from mlx_vlm.utils import load

        self.predict = predict
        self.model, self.processor = load(str(folder))

    def answer(self, request, truncate):
        if not truncate:
            raise ValueError('this model always cuts a long state, so "truncate": false is not possible')
        refuse_media(request, "audio", "videos")
        with download():
            images = [inline(item) for item in request.get("images") or ()]
        questions = request["questions"]
        result = self.predict(
            self.model, self.processor, request.get("state"), questions, images=images or None
        )
        answers = {name: in_system_one(answer, questions[name]) for name, answer in result["answers"].items()}
        usage = {"input_tokens": 0, "output_tokens": 0, **result.get("usage", {})}
        return {"model": request["model"], "answers": answers, "usage": usage}


def in_system_one(answer, question):
    """An answer of the shared decision API, in the form of the System One API."""
    if answer["type"] == "bool":
        return {"type": "noul", "noul": answer["probability"]}
    odds = answer["probabilities"]
    form = {"type": answer["type"], answer["type"]: answer["value"], "confidence": max(odds.values())}
    if answer["type"] == "score":
        form["legend"] = {str(level): text for level, text in enumerate(question["criteria"])}
    return {**form, "probabilities": odds}


def refuse_media(request, *kinds):
    for kind in kinds:
        if request.pop(kind, None):
            raise ValueError(f"this model does not take {kind}")


@contextlib.contextmanager
def download():
    """Ends a slow download. The calls come one at a time, so the next ones wait for this one."""

    def stop(*_):
        raise TimeoutError(f"the images did not arrive in {MEDIA_TIME} seconds")

    signal.signal(signal.SIGALRM, stop)
    signal.alarm(MEDIA_TIME)
    try:
        yield
    except urllib.error.URLError as error:
        raise ValueError(f"an image did not arrive: {error.reason}") from error
    finally:
        signal.alarm(0)


def remote(item):
    """An image as a web address or a data address. A file path is not possible."""
    if not isinstance(item, str) or not item:
        raise ValueError("an image is a data URL, base64 text, or an http(s) URL")
    if item.startswith(("http://", "https://", "data:")):
        return item
    return "data:image/png;base64," + item


def fetch(address):
    with urllib.request.urlopen(address) as response:
        return response.read()


def inline(item):
    """An image as a data address, so that the model has nothing to download."""
    address = remote(item)
    if address.startswith("data:"):
        return address
    return "data:image/png;base64," + base64.b64encode(fetch(address)).decode()


def picture(item):
    from PIL import Image

    address = remote(item)
    if address.startswith("data:"):
        try:
            data = base64.b64decode(address.partition(",")[2], validate=True)
        except ValueError:
            raise ValueError("an image is a data URL, base64 text, or an http(s) URL") from None
    else:
        data = fetch(address)
    return Image.open(io.BytesIO(data)).convert("RGB")


def reply(model, name, body):
    """The HTTP status and the answer for one request body."""
    started = time.perf_counter()
    try:
        request = json.loads(body)
        if not isinstance(request, dict):
            raise ValueError("the request is not a JSON object")
        request.setdefault("model", name)
        truncate = bool(request.pop("truncate", True))
        answer = model.answer(request, truncate)
    except TooLong as error:
        return 413, problem(f"maximum context length exceeded: {error}")
    except KeyError as error:
        return 400, problem(f"the request has no {error}")
    except AttributeError as error:
        return 400, problem(f"a question does not have the form that this model needs: {error}")
    except (ValueError, TypeError, OSError) as error:
        return 400, problem(str(error))
    except Exception as error:  # one bad call must not stop the program
        return 500, problem(f"{type(error).__name__}: {error}")
    answer["usage"]["latency_ms"] = round((time.perf_counter() - started) * 1000, 1)
    return 200, answer


def problem(text):
    return {"error": {"message": text}}


def server(port, model, name):
    class Handler(BaseHTTPRequestHandler):
        timeout = 5  # a connection that sends nothing must not stop the calls

        def do_GET(self):
            self.send(200, {"status": "ok"})

        def do_POST(self):
            self.send(*reply(model, name, self.rfile.read(int(self.headers["Content-Length"]))))

        def send(self, status, answer):
            data = json.dumps(answer, ensure_ascii=False).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, *_):
            pass  # mlx-console writes one line for each call

    return HTTPServer(("127.0.0.1", port), Handler)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--model", type=pathlib.Path, required=True, help="the model folder")
    parser.add_argument("--name", required=True, help="the model name in an answer")
    parser.add_argument("--port", type=int, required=True)
    options = parser.parse_args()
    own = (options.model / "clef_mlx.py").exists()
    loaded = OwnProgram(options.model) if own else DecisionModel(options.model)
    server(options.port, loaded, options.name).serve_forever()
