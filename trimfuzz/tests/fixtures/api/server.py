"""A small notes API with planted bugs. `BUGS` names the ones that are on, and without it the API is correct."""
import json
import os
import re
import sys
import threading
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, unquote, urlsplit

BUGS = set(os.environ.get("BUGS", "").split())
USERS = {os.environ.get("ANNE_TOKEN", "anne-token"): "anne", os.environ.get("BOB_TOKEN", "bob-token"): "bob"}
SPEC = Path(__file__).with_name("openapi.json").read_bytes()
notes = {}
deleted = {}
lock = threading.Lock()


class Problem(Exception):
    def __init__(self, status, text):
        super().__init__(text)
        self.status = status


def whole_number(query, name, usual, least, most):
    text = query.get(name, [str(usual)])[-1]
    if not (text.isascii() and text.lstrip("-").isdigit() and len(text) < 10):
        raise Problem(400, f"{name} must be a whole number")
    if not least <= int(text) <= most:
        raise Problem(400, f"{name} must be from {least} to {most}")
    return int(text)


def note_from(body):
    if not isinstance(body, dict) or not isinstance(body.get("title"), str):
        raise Problem(400, "title must be text")
    title, pages = body["title"], body.get("pages")
    if "empty-title" not in BUGS and not title:
        raise Problem(400, "title must not be empty")
    if "pages" in body and (isinstance(pages, bool) or not isinstance(pages, int)):
        raise Problem(400, "pages must be a whole number")
    if "null-pages" not in BUGS:
        pages = pages or 0
    return {"title": title, "initial": title[0].upper(), "pages": pages}


def total(start, end, step):
    if "endless" not in BUGS and step == 0:
        raise Problem(400, "step must not be 0")
    days = 0
    while start < end:
        start += step
        days += 1
    return {"days": days}


def invite(body):
    # The spec only says that a code is text, so nobody can know this from it.
    code = body.get("code") if isinstance(body, dict) else None
    if not isinstance(code, str) or not re.fullmatch(r"(club|team)-[0-9]{4}", code):
        raise Problem(400, "there is no such code")
    seats = {"club": 10} if "team-code" in BUGS else {"club": 10, "team": 5}
    return {"seats": seats[code.split("-")[0]]}


class Api(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def answer(self, status, body=None):
        data = b"" if body is None else body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(status)
        if status != 204:
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def user(self):
        user = USERS.get(self.headers.get("Authorization", "").removeprefix("Bearer "))
        if user is None:
            raise Problem(401, "sign in first")
        return user

    def body(self):
        try:
            return json.loads(self.raw)
        except ValueError:
            raise Problem(400, "the body must be JSON") from None

    def handle_all(self):
        length = self.headers.get("Content-Length", "0")
        self.raw = self.rfile.read(int(length)) if length.isdigit() else b""
        url = urlsplit(self.path)
        try:
            self.route(url.path, parse_qs(url.query, keep_blank_values=True))
        except Problem as problem:
            self.answer(problem.status, {"error": str(problem)})
        except Exception:
            import traceback

            traceback.print_exc()
            self.answer(500, {"error": "something went wrong"})

    do_GET = do_POST = do_PUT = do_DELETE = do_PATCH = do_OPTIONS = do_TRACE = handle_all

    def route(self, path, query):
        if (self.command, path) == ("GET", "/openapi.json"):
            return self.answer(200, SPEC)
        no_door = "open-delete" in BUGS and self.command == "DELETE"
        user = None if no_door else self.user()
        if path == "/notes":
            return self.collection(user)
        if path.startswith("/notes/"):
            return self.item(user, unquote(path.removeprefix("/notes/")))
        if (self.command, path) == ("POST", "/invites"):
            return self.answer(201, invite(self.body()))
        if (self.command, path) == ("GET", "/total"):
            step = whole_number(query, "step", 1, 0, 1000)
            return self.answer(200, total(whole_number(query, "start", 0, 0, 1000), whole_number(query, "end", 10, 0, 1000), step))
        if (self.command, path) == ("GET", "/search"):
            limit = whole_number(query, "limit", 10, -1000 if "native-crash" in BUGS else 0, 1000)
            if limit < 0:
                # Like a library in C that reads outside its memory.
                sys.stderr.write("search: bad limit\n")
                sys.stderr.flush()
                os.abort()
            with lock:
                found = [n for n in notes.values() if n["owner"] == user and query.get("q", [""])[-1] in n["title"]]
            return self.answer(200, found[:limit])
        raise Problem(404, "there is nothing here")

    def collection(self, user):
        if self.command == "GET":
            with lock:
                return self.answer(200, [n for n in notes.values() if n["owner"] == user])
        if self.command != "POST":
            raise Problem(405, "use GET or POST")
        note = {"id": str(uuid.uuid4()), "owner": user, **note_from(self.body())}
        with lock:
            notes[note["id"]] = note
        self.answer(201, note)

    def item(self, user, key):
        with lock:
            note = notes.get(key)
        if "after-delete" in BUGS and self.command == "GET" and key in deleted:
            note = {"deleted": deleted[key]["at"]}
        open_to_all = {"GET": "open-read", "PUT": "open-write", "DELETE": "open-delete"}.get(self.command, "") in BUGS
        if note is None or (note["owner"] != user and not open_to_all):
            raise Problem(404, "no such note")
        if self.command == "GET":
            return self.answer(200, note)
        if self.command == "PUT":
            changed = {**note, **note_from(self.body())}
            with lock:
                notes[key] = changed
            return self.answer(200, changed)
        if self.command == "DELETE":
            with lock:
                notes.pop(key, None)
                deleted[key] = None
            return self.answer(204)
        raise Problem(405, "use GET, PUT or DELETE")


if "PID_FILE" in os.environ:
    Path(os.environ["PID_FILE"]).write_text(str(os.getpid()))
ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Api).serve_forever()
