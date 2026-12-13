import json
import os
import subprocess
import sys
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "unregistered.py"

UNREGISTERED = (422, {"message": "Token request failed", "errors": [{"code": "invalid-publisher"}]})
REGISTERED = (200, {"success": True, "token": "pypi-secret"})


class FakeServer(BaseHTTPRequestHandler):
    """Stands in for both GitHub's OIDC endpoint and PyPI."""

    def reply(self, status, body):
        self.send_response(status)
        self.end_headers()
        self.wfile.write(body if isinstance(body, bytes) else json.dumps(body).encode())

    def do_GET(self):
        if self.path.startswith("/id-token"):
            ok = self.headers["Authorization"] == "bearer runner-secret" and "audience=pypi" in self.path
            self.reply(200 if ok else 401, {"value": "jwt-secret"})
        elif self.path == "/_/oidc/audience":
            self.reply(200, {"audience": "pypi"})
        elif self.path == "/pypi/trimtest/json":
            self.reply(self.server.project, {})
        else:
            self.reply(404, {})

    def do_POST(self):
        sent = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path == "/_/oidc/mint-token" and sent == {"token": "jwt-secret"}:
            self.reply(*self.server.mint)
        else:
            self.reply(400, {})

    def log_message(self, *args):
        pass


class UnregisteredTest(unittest.TestCase):
    def run_script(self, mint, project, env=None):
        server = ThreadingHTTPServer(("127.0.0.1", 0), FakeServer)
        server.mint, server.project = mint, project
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        url = f"http://127.0.0.1:{server.server_port}"
        environment = {
            **os.environ,
            "PYPI_URL": url,
            "ACTIONS_ID_TOKEN_REQUEST_URL": f"{url}/id-token?x=1",
            "ACTIONS_ID_TOKEN_REQUEST_TOKEN": "runner-secret",
            **(env or {}),
        }
        result = subprocess.run([sys.executable, str(SCRIPT)], env=environment, capture_output=True, text=True)
        for secret in ("jwt-secret", "runner-secret", "pypi-secret"):
            self.assertNotIn(secret, result.stdout + result.stderr)
        return result

    def test_no_publisher_yet_and_no_project_passes_with_a_warning(self):
        result = self.run_script(UNREGISTERED, 404)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("::warning::", result.stdout)

    def test_a_publisher_that_stopped_matching_an_existing_project_fails(self):
        self.assertEqual(self.run_script(UNREGISTERED, 200).returncode, 1)

    def test_a_configured_publisher_means_the_upload_itself_failed(self):
        self.assertEqual(self.run_script(REGISTERED, 404).returncode, 1)

    def test_any_other_refusal_fails(self):
        refusal = (422, {"errors": [{"code": "invalid-pending-publisher"}]})
        self.assertEqual(self.run_script(refusal, 404).returncode, 1)

    def test_an_outage_fails(self):
        self.assertEqual(self.run_script((503, b"<html>"), 404).returncode, 1)
        self.assertEqual(self.run_script(UNREGISTERED, 503).returncode, 1)

    def test_a_job_without_id_token_permission_fails(self):
        result = self.run_script(UNREGISTERED, 404, env={"ACTIONS_ID_TOKEN_REQUEST_URL": ""})
        self.assertEqual(result.returncode, 1)


if __name__ == "__main__":
    unittest.main()
