"""A child forked during the parent's first TLS connection or request (#424).

What a process sets up once, on the first use, was waited for by the child for
good when the parent was half way through it: it hung, or on macOS was killed.
"""
import os
import pathlib
import shutil
import subprocess
import sys

import pytest

SCRIPT = str(pathlib.Path(__file__).with_name("first_connection_child.py"))
# Where the parent is at the fork depends on the machine, so several.
DELAYS_S = (0, 0.001, 0.003, 0.01)

pytestmark = pytest.mark.skipif(not hasattr(os, "fork"), reason="no os.fork")

OPENSSL_CONFIG = """
[req]
distinguished_name = dn
[dn]
[ca]
basicConstraints = critical, CA:TRUE
keyUsage = critical, keyCertSign
[leaf]
basicConstraints = critical, CA:FALSE
extendedKeyUsage = serverAuth
subjectAltName = IP:127.0.0.1
"""


@pytest.fixture(scope="module")
def server(tmp_path_factory):
    """A TLS server for ``127.0.0.1``: its two ports and its CA."""
    openssl = shutil.which("openssl")
    if openssl is None:
        pytest.skip("no openssl command to make a certificate with")
    directory = tmp_path_factory.mktemp("tls")
    (directory / "openssl.cnf").write_text(OPENSSL_CONFIG)

    def run(command):
        subprocess.run(
            [openssl, *command.split()], cwd=str(directory), check=True, capture_output=True
        )

    new_key = "-newkey rsa:2048 -nodes -config openssl.cnf"
    run(f"req -x509 {new_key} -extensions ca -subj /CN=test-ca -days 2 -keyout ca.key -out ca.pem")
    run(f"req {new_key} -subj /CN=127.0.0.1 -keyout key.pem -out leaf.csr")
    run(
        "x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 2"
        " -extfile openssl.cnf -extensions leaf -out cert.pem"
    )
    process = subprocess.Popen(
        [sys.executable, SCRIPT, "serve", str(directory / "cert.pem"), str(directory / "key.pem")],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        ws_port, rest_port = process.stdout.readline().split()
        yield {"ws": ws_port, "rest": rest_port, "ca": str(directory / "ca.pem")}
    finally:
        process.stdin.close()
        process.wait(timeout=5)
        process.stdout.close()


@pytest.mark.timeout(60, method="thread")
@pytest.mark.parametrize("verify", ["ca", "insecure"])
@pytest.mark.parametrize("mode", ["ws", "rest"])
def test_fork_during_first_connection(server, mode, verify):
    ca = server["ca"] if verify == "ca" else "insecure"
    for delay in DELAYS_S:
        # A process of its own each time: only its first use is the first.
        done = subprocess.run(
            [sys.executable, SCRIPT, mode, str(delay), server[mode], ca],
            capture_output=True,
            text=True,
            timeout=30,
        )
        assert done.returncode == 0 and done.stdout.strip() == "ok", (
            delay,
            done.returncode,
            done.stdout,
            done.stderr,
        )
