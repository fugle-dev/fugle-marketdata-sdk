#!/usr/bin/env python3
"""Run the code samples against a local server (#547, #552).

    scripts/check-codesamples-run.py python   # with the interpreter that has the SDK
    scripts/check-codesamples-run.py node     # after `npm run build` in js/
    scripts/check-codesamples-run.py csharp   # after `cargo build --release -p marketdata-uniffi`
    scripts/check-codesamples-run.py go       # the same
    scripts/check-codesamples-run.py rust     # after `cargo fetch`

C#, Go and Rust are compiled from copies of the samples that take the server's
address from the environment. `--build <dir>` only compiles them, and
`--prebuilt <dir>` runs what that left, so that CI can run them under
scripts/loopback-only.py.

A sample must exit 0, write nothing to stderr, and send exactly the request
endpoints.json records for its endpoint. The server answers `{}`.
"""

import argparse
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qsl, unquote, urlencode, urlsplit

ROOT = Path(__file__).resolve().parent.parent
DIR = ROOT / "docs" / "codesamples"
URL_VARIABLE = "CODESAMPLES_BASE_URL"

spec = importlib.util.spec_from_file_location("build_codesamples", ROOT / "scripts" / "build-codesamples.py")
build = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build)

# Where an SDK is known to differ from the request endpoints.json records, only
# the difference: parameters it adds, and what it appends to a value.
EXCEPTIONS = {
    # FubonNeo's request classes add these two whenever isNormal is true.
    ("csharp", "stock-intraday-tickers"): {"add": {"isAttention": "false", "isDisposition": "false"}},
    # From and To are DateTime, so a month is sent as its first day; the server
    # reads the year and month only.
    ("csharp", "stock-ownership-director-holdings"): {"suffix": {"from": "-01", "to": "-01"}},
}

# What each language is run or compiled with, and what to install to get it.
TOOLS = {"node": ("node", "Node.js"), "csharp": ("dotnet", "the .NET SDK"), "go": ("go", "Go"), "rust": ("cargo", "Rust")}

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


def parse(request):
    """A request as (path, query parameters in no particular order)."""
    url = urlsplit(request)
    return unquote(url.path), sorted(parse_qsl(url.query, keep_blank_values=True))


def expected_request(lang, slug, request):
    """What `lang` should send for `request`, parsed."""
    path, query = parse(request)
    difference = EXCEPTIONS.get((lang, slug), {})
    suffix = difference.get("suffix", {})
    query = [(name, value + suffix.get(name, "")) for name, value in query]
    return path, sorted(query + list(difference.get("add", {}).items()))


def problems(lang, slug, request, returncode, stderr, sent):
    """Why a run of a sample fails, `request` being the one recorded for it."""
    expected = expected_request(lang, slug, request)
    if returncode != 0:
        yield f"exit status {returncode}"
    if stderr:
        yield f"wrote to stderr:\n{stderr}"
    if [parse(r) for r in sent] != [expected]:
        path, query = expected
        wanted = path + ("?" + urlencode(query, safe=",!") if query else "")
        yield f"sent {sent}, expected ['{wanted}']"


def replace_once(path, slug, old, new):
    text = path.read_text(encoding="utf-8")
    if text.count(old) != 1:
        sys.exit(f"{slug}: expected `{old}` exactly once in {path.name}")
    path.write_text(text.replace(old, new), encoding="utf-8")


def compile_csharp(slugs, work):
    sources = work / "src"
    sources.mkdir(parents=True, exist_ok=True)
    for slug in slugs:
        copy = sources / f"{slug}.cs"
        shutil.copy(DIR / "csharp" / copy.name, copy)
        replace_once(
            copy,
            slug,
            'new RestClient("YOUR_API_KEY")',
            'new RestClient(new RestClientOptions { ApiKey = "YOUR_API_KEY", '
            f'BaseUrl = Environment.GetEnvironmentVariable("{URL_VARIABLE}") }})',
        )
    script = ROOT / "scripts" / "check-codesamples-csharp.sh"
    subprocess.run([str(script), str(sources), str(work / "build")], check=True)


def compile_go(slugs, work):
    sources = work / "src"
    shutil.rmtree(sources, ignore_errors=True)
    shutil.copytree(DIR / "go", sources)
    replace_once(sources / "go.mod", "go.mod", "=> ../../../bindings", f"=> {(ROOT / 'bindings').as_posix()}")
    for slug in slugs:
        copy = sources / slug / "main.go"
        replace_once(copy, slug, '\t"log"\n', '\t"log"\n\t"os"\n')
        replace_once(
            copy,
            slug,
            'marketdata.WithApiKey("YOUR_API_KEY")',
            f'marketdata.WithApiKey("YOUR_API_KEY"), marketdata.WithBaseUrl(os.Getenv("{URL_VARIABLE}"))',
        )
    (work / "bin").mkdir(exist_ok=True)
    subprocess.run(["go", "build", "-o", str(work / "bin") + os.sep, "./..."], cwd=sources, check=True)


def compile_rust(slugs, work):
    """Build them as a package of their own that depends on rust/ by path,
    with the versions of the workspace's Cargo.lock, so nothing is resolved
    anew and the SDK never comes from crates.io."""
    package = work / "src"
    shutil.rmtree(package, ignore_errors=True)
    for directory in ("src/bin", "examples"):
        (package / directory).mkdir(parents=True)
    # `[workspace]`: this is not a member of any workspace above it.
    sdk = (ROOT / "rust").as_posix()
    manifest = (
        '[package]\nname = "codesamples"\nversion = "0.0.0"\nedition = "2021"\npublish = false\n\n'
        f'[dependencies]\nfugle-marketdata = {{ path = "{sdk}" }}\n\n'
        '[lints.rust]\nwarnings = "deny"\n\n[workspace]\n'
    )
    (package / "Cargo.toml").write_text(manifest, encoding="utf-8")
    shutil.copy(ROOT / "Cargo.lock", package / "Cargo.lock")
    for slug in slugs:
        source = DIR / "rust" / f"{slug}.rs"
        # The sample as it is, which is only checked, and the copy that is run.
        shutil.copy(source, package / "examples" / source.name)
        copy = package / "src" / "bin" / source.name
        shutil.copy(source, copy)
        replace_once(
            copy,
            slug,
            'RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()))',
            'RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()))'
            f'.base_url(&std::env::var("{URL_VARIABLE}")?)',
        )
    target = Path(os.environ.get("CARGO_TARGET_DIR") or work / "target").resolve()
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    for arguments in (["check", "--examples"], ["build", "--bins"]):
        subprocess.run(["cargo", *arguments, "--offline"], cwd=package, env=env, check=True)
    (work / "bin").mkdir(exist_ok=True)
    for slug in slugs:
        shutil.copy(target / "debug" / slug, work / "bin" / slug)


def command(lang, slug, work, base_url):
    if lang == "python":
        return [sys.executable, "-c", PYTHON_SHIM, str(DIR / "python" / f"{slug}.py"), base_url]
    if lang == "node":
        return ["node", "-e", NODE_SHIM, str(DIR / "node" / f"{slug}.js"), base_url, str(ROOT / "js")]
    if lang == "csharp":
        return ["dotnet", str(work / "build" / slug / "bin" / "Debug" / "net8.0" / f"{slug}.dll")]
    return [str(work / "bin" / slug)]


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


def run(lang, samples, work):
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base_url = f"http://127.0.0.1:{server.server_port}"

    env = dict(os.environ, **{URL_VARIABLE: base_url})
    library = str(ROOT / "target" / "release")
    for name in ("LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH"):
        env[name] = os.pathsep.join(filter(None, [library, env.get(name)]))

    failed = 0
    for slug, request in samples.items():
        requests.clear()
        result = subprocess.run(
            command(lang, slug, work, base_url), env=env, capture_output=True, text=True, timeout=60
        )
        found = list(problems(lang, slug, request, result.returncode, result.stderr, requests))
        if found:
            failed += 1
            print(f"FAIL {lang} {slug}: " + "; ".join(found))

    server.shutdown()
    print(f"{len(samples)} {lang} samples run, {failed} failed")
    return failed


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("lang", choices=list(build.LANGS))
    phase = parser.add_mutually_exclusive_group()
    phase.add_argument("--build", type=Path, metavar="DIR")
    phase.add_argument("--prebuilt", type=Path, metavar="DIR")
    args = parser.parse_args()
    compiler = {"csharp": compile_csharp, "go": compile_go, "rust": compile_rust}.get(args.lang)
    if compiler is None and (args.build or args.prebuilt):
        parser.error("--build and --prebuilt are for csharp, go and rust")
    # What `--prebuilt` left of go and rust are programs of their own.
    if args.lang in TOOLS and not (args.prebuilt and args.lang in ("go", "rust")):
        tool, install = TOOLS[args.lang]
        if not shutil.which(tool):
            sys.exit(f"{tool} not found: install {install} to check the {args.lang} samples")

    endpoints = json.loads((DIR / "endpoints.json").read_text(encoding="utf-8"))
    samples = {
        endpoint["slug"]: endpoint["request"]
        for key, endpoint in endpoints.items()
        if (key, args.lang) not in build.MISSING
    }
    absent = [s for s in samples if not (DIR / build.LANGS[args.lang][1].format(s)).is_file()]
    if absent or not samples:
        sys.exit(f"no {args.lang} sample for: {', '.join(absent) or 'any endpoint'}")

    with tempfile.TemporaryDirectory() as temporary:
        work = (args.build or args.prebuilt or Path(temporary)).resolve()
        if compiler and not args.prebuilt:
            compiler(samples, work)
        if args.build:
            return
        sys.exit(1 if run(args.lang, samples, work) else 0)


if __name__ == "__main__":
    main()
