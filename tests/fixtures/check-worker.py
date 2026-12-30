#!/usr/bin/python3
"""Private supervisor workers for scripts/test-lifecycle.js."""
import json
import os
from pathlib import Path
import socketserver
import sqlite3
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

home = Path(os.environ["HOME"])
assert home.name.startswith(".check-")
assert "REPOSUITE_CLOUD_WSS" not in os.environ
gateway = "REPOSUITE_GATEWAY_STATE" in os.environ


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if gateway:
            assert self.path == "/v1/cloud/status"
            body = {"enabled": False, "online": False, "paired": False}
        else:
            assert self.path == "/v1/daemon"
            assert self.headers["Authorization"] == "Bearer check"
            body = {"daemon": {"activeSessions": 0}}
        reply = json.dumps(body).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(reply)))
        self.end_headers()
        self.wfile.write(reply)


if gateway:
    store = Path(sys.argv[3])
    assert store == home / "gateway/store"
    db = sqlite3.connect(store / "host.sqlite3")
    db.execute("CREATE TABLE IF NOT EXISTS fixture (v INTEGER)")
    db.close()
    server = socketserver.UnixStreamServer(sys.argv[5], Handler)
else:
    server = HTTPServer(("127.0.0.1", 0), Handler)
    config = home / "relay/config"
    config.mkdir()
    (config / "api.token").write_text("check")
    (config / "relay.json").write_text(json.dumps({"listenPort": server.server_port}))
server.serve_forever()
