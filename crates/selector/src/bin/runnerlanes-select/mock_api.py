"""Synthetic API for the adapter tests. Listens on 127.0.0.1 with TLS.

usage: mock_api.py DIRECTORY SCENARIO
DIRECTORY receives the certificate and `requests`, one line per request.
"""

import http.server
import json
import pathlib
import ssl
import subprocess
import sys
import time
from email.utils import formatdate

directory, scenario = pathlib.Path(sys.argv[1]), sys.argv[2]
LABELS = [("self-hosted", "read-only"), ("X64", "read-only"), ("pc-win", "custom"), ("open", "custom")]


def runner(number, labels=LABELS, **changes):
    entry = {
        "id": number,
        "name": "synthetic",
        "os": "Windows",
        "status": "online",
        "busy": False,
        "labels": [{"id": i, "name": n, "type": t} for i, (n, t) in enumerate(labels)],
    }
    return entry | changes


def listing(page):
    other = [runner(n, [("other", "custom")], status="offline") for n in range(100, 250)]
    if scenario in ("pages", "slow_end"):
        everyone = other + [runner(1)]
        return {"total_count": len(everyone), "runners": everyone[(page - 1) * 100 : page * 100]}
    if scenario == "missing_page":
        return {"total_count": 151, "runners": other[:100] if page == 1 else []}
    if scenario == "hostile_text":
        return {"total_count": 1, "runners": [runner(1, [("pc-win\nend", "custom"), ("$(id) ,+open", "custom")])]}
    if scenario == "wrong_type":
        return {"total_count": 1, "runners": [runner(1, busy="false")]}
    return {"total_count": 1, "runners": [runner(1)]}


def arguments_and_environments():
    """What other processes could read about the running curl."""
    seen = b""
    for process in pathlib.Path("/proc").glob("[0-9]*"):
        try:
            if b"curl" in (process / "comm").read_bytes():
                seen += (process / "cmdline").read_bytes() + (process / "environ").read_bytes()
        except OSError:
            pass
    return seen


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def send_head(self, status, length, age=0, **headers):
        self.send_response_only(status)
        self.send_header("Date", formatdate(time.time() - age, usegmt=True))
        if length is not None:
            self.send_header("Content-Length", str(length))
        self.send_header("Connection", "close")
        for name, value in headers.items():
            self.send_header(name.replace("_", "-"), value)
        self.end_headers()

    def send(self, body, status=200, **options):
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_head(status, len(data), **options)
        self.wfile.write(data)

    def do_GET(self):
        token = self.headers.get("Authorization", "")
        leaked = token.removeprefix("Bearer ").encode() in arguments_and_environments()
        who = "management" if token.startswith("Bearer mmmm") else "job"
        with open(directory / "requests", "a", encoding="utf-8") as log:
            log.write(f"{who} {self.headers['Host']} {self.path}{' LEAKED' if leaked else ''}\n")
        try:
            if "/actions/runners" in self.path:
                self.runners(int(self.path.rsplit("=", 1)[1]))
            elif "/actions/runs/" in self.path:
                self.run()
            else:
                self.repository()
        except (BrokenPipeError, ConnectionResetError, ssl.SSLError):
            pass

    def lookup_age(self, name):
        # A date in the future means that the client's clock is slow.
        return {f"old_{name}": 600, f"slow_clock_{name}": -30}.get(scenario, 0)

    def run(self):
        if scenario == "slow_end":
            time.sleep(1.7)
        if scenario == "lookup_denied":
            return self.send({"message": "no"}, 403)
        kind = "Bot" if scenario == "bot_rerun" else "User"
        self.send(
            {
                "event": "push" if scenario == "other_event" else "pull_request",
                "run_attempt": 2 if scenario == "other_attempt" else 1,
                "repository": {"id": 8 if scenario == "other_run" else 7, "private": True},
                "head_repository": {"id": 9 if scenario == "other_head" else 7},
                "actor": {"type": "User"},
                "triggering_actor": {"type": kind},
            },
            age=self.lookup_age("run"),
        )

    def repository(self):
        public = scenario == "now_public"
        self.send(
            {
                "id": 8 if scenario == "reused_name" else 7,
                "private": not public,
                "visibility": "public" if public else "private",
            },
            age=self.lookup_age("repository"),
        )

    def runners(self, page):
        if scenario == "redirect":
            return self.send(b"", 302, Location="https://api.github.com/stolen")
        if scenario == "slow_end" and page == 1:
            time.sleep(1.7)
        if scenario == "slow" or (scenario == "slow_end" and page == 2):
            time.sleep(5)
        if scenario == "too_large":
            return self.send(b'{"total_count": 0, "runners": []' + b" " * (2 << 20) + b"}")
        if scenario == "endless":
            self.send_head(200, None)
            while True:
                self.wfile.write(b" " * 65536)
        if scenario == "cut":
            self.send_head(200, 5000)
            self.wfile.write(b'{"total_count": 1')
            return None
        if scenario == "not_json":
            return self.send(b"<html>")
        if scenario == "expired":
            return self.send({"message": "Bad credentials"}, 401)
        if scenario == "limited":
            return self.send({"message": "slow down"}, 403, Retry_After="60")
        if scenario == "exhausted":
            return self.send({"message": "slow down"}, 403, X_RateLimit_Remaining="0")
        if scenario == "forbidden":
            return self.send({"message": "no"}, 403, X_RateLimit_Remaining="17")
        if scenario == "broken":
            return self.send({"message": "oops"}, 502)
        return self.send(listing(page), age=60 if scenario == "old" else 0)


subprocess.run(
    ["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes"]
    + ["-keyout", directory / "server.pem", "-out", directory / "ca.pem", "-days", "1"]
    + ["-subj", "/CN=synthetic", "-addext", "subjectAltName=DNS:api.github.com"],
    check=True,
    stderr=subprocess.DEVNULL,
)
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(directory / "ca.pem", directory / "server.pem")
server.socket = context.wrap_socket(server.socket, server_side=True)
print(server.server_address[1], flush=True)
server.serve_forever()
