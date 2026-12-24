#!/usr/bin/env python3
"""Run the Python or Node.js code samples against a local server (#547).

    scripts/check-codesamples-run.py python   # with the interpreter that has the SDK
    scripts/check-codesamples-run.py node     # after `npm run build` in js/

Each sample must send exactly one request, to the path of its endpoint. The
server answers `{}`, so only the request is checked, not the output.
"""

import json
import re
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DIR = ROOT / "docs" / "codesamples"

# Each runs a sample unchanged, with the client pointed at the local server.
PYTHON_SHIM = """
import runpy, sys
import fugle_marketdata
real = fugle_marketdata.RestClient
fugle_marketdata.RestClient = lambda **options: real(base_url=sys.argv[2], **options)
runpy.run_path(sys.argv[1], run_name="__main__")
"""
NODE_SHIM = """
const Module = require('module');
const [sample, baseUrl, sdk] = process.argv.slice(1);
const load = Module._load;
Module._load = function (request, ...rest) {
  if (request !== '@fugle/marketdata') return load.call(this, request, ...rest);
  const real = load.call(this, sdk, ...rest);
  class RestClient extends real.RestClient {
    constructor(options) { super({ ...options, baseUrl }); }
  }
  return { ...real, RestClient };
};
require(sample);
"""

requests = []


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        requests.append(self.path)
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", "2")
        self.end_headers()
        self.wfile.write(b"{}")

    def log_message(self, *args):
        pass


def main():
    lang = sys.argv[1] if len(sys.argv) == 2 else ""
    if lang not in ("python", "node"):
        sys.exit(__doc__)

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base_url = f"http://127.0.0.1:{server.server_port}"

    endpoints = json.loads((DIR / "endpoints.json").read_text(encoding="utf-8"))
    checked = failed = 0
    for key, slug in endpoints.items():
        sample = DIR / lang / f"{slug}.{'py' if lang == 'python' else 'js'}"
        if not sample.is_file():
            continue
        if lang == "python":
            command = [sys.executable, "-c", PYTHON_SHIM, str(sample), base_url]
        else:
            command = ["node", "-e", NODE_SHIM, str(sample), base_url, str(ROOT / "js")]
        requests.clear()
        result = subprocess.run(command, capture_output=True, text=True, timeout=60)
        path = re.sub(r"\\\{\w+\\\}", "[^/?]+", re.escape(key.split(" ", 1)[1]))
        checked += 1
        if len(requests) != 1 or not re.fullmatch(path + r"(\?.*)?", requests[0]):
            failed += 1
            print(f"FAIL {sample.relative_to(ROOT)}: requests {requests}\n{result.stderr}")

    server.shutdown()
    print(f"{checked} {lang} samples run, {failed} failed")
    sys.exit(1 if failed or not checked else 0)


if __name__ == "__main__":
    main()
