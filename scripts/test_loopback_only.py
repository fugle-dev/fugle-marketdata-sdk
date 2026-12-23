#!/usr/bin/env python3
"""Tests for loopback-only.py. Linux only, like the script."""
import os
import subprocess
import sys
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "loopback-only.py"
CLEAN = "nothing but this machine was contacted"


def guard(*command: str, **kwargs) -> subprocess.CompletedProcess:
    return subprocess.run([sys.executable, str(SCRIPT), *command], capture_output=True, text=True, timeout=60, **kwargs)


def python(code: str, **kwargs) -> subprocess.CompletedProcess:
    return guard(sys.executable, "-c", code, **kwargs)


def swallowed(attempt: str) -> str:
    """A test that expects an error and passes on any, as those in #488 did."""
    return f"import socket\ntry:\n    {attempt}\nexcept OSError:\n    print('failed as expected')\n"


@unittest.skipUnless(sys.platform.startswith("linux"), "needs Linux")
class LoopbackOnly(unittest.TestCase):
    def assert_caught(self, done: subprocess.CompletedProcess, what: str) -> None:
        self.assertEqual(done.returncode, 1, done.stderr)
        self.assertIn("tried to reach another machine", done.stderr)
        self.assertIn(what, done.stderr)

    def test_loopback_works(self):
        for family, address in (("AF_INET", "127.0.0.1"), ("AF_INET6", "::1"), ("AF_INET", "localhost")):
            with self.subTest(address):
                done = python(
                    "import socket\n"
                    f"server = socket.create_server(({address!r}, 0), family=socket.{family})\n"
                    f"socket.create_connection(({address!r}, server.getsockname()[1])).sendall(b'hi')\n"
                    "print(server.accept()[0].recv(2))\n"
                )
                self.assertEqual((done.returncode, done.stdout), (0, "b'hi'\n"), done.stderr)
                self.assertIn(CLEAN, done.stderr)

    def test_a_refused_loopback_connection_is_not_an_attempt(self):
        done = python(swallowed("socket.create_connection(('127.0.0.1', 9))"))
        self.assertEqual((done.returncode, done.stdout), (0, "failed as expected\n"), done.stderr)

    def test_a_swallowed_lookup_fails_the_command(self):
        done = python(swallowed("socket.create_connection(('api.example.com', 443))"))
        self.assertEqual(done.stdout, "failed as expected\n")
        self.assert_caught(done, "DNS lookup of api.example.com")

    def test_a_reserved_name_is_not_an_attempt(self):
        done = python(swallowed("socket.create_connection(('proxied.invalid', 443))"))
        self.assertEqual((done.returncode, done.stdout), (0, "failed as expected\n"), done.stderr)
        self.assert_caught(python(swallowed("socket.create_connection(('invalid.example.com', 443))")), "invalid.example.com")

    def test_a_swallowed_connection_fails_the_command(self):
        for address, what in (("198.51.100.7", "TCP to 198.51.100.7 port 443 (1)"), ("2001:db8::7", "TCP to [2001:db8::7] port 443 (1)")):
            with self.subTest(address):
                self.assert_caught(python(swallowed(f"socket.create_connection(({address!r}, 443), timeout=1.5)")), what)

    def test_a_datagram_sent_right_before_exit_is_seen(self):
        done = python("import socket\nsocket.socket(socket.AF_INET, socket.SOCK_DGRAM).sendto(b'x', ('198.51.100.7', 5000))")
        self.assert_caught(done, "UDP to 198.51.100.7 port 5000")

    def test_a_link_local_ipv4_address_is_an_attempt(self):
        # Cloud metadata services are at 169.254.169.254.
        done = python("import socket\nsocket.socket(socket.AF_INET, socket.SOCK_DGRAM).sendto(b'x', ('169.254.169.254', 80))")
        self.assert_caught(done, "UDP to 169.254.169.254 port 80")

    def test_a_local_proxy_does_not_hide_an_attempt(self):
        code = "import urllib.request\ntry:\n    urllib.request.urlopen('http://api.example.com/')\nexcept OSError:\n    pass\n"
        proxy = {"http_proxy": "http://127.0.0.1:9", "HTTP_PROXY": "http://127.0.0.1:9", "ALL_PROXY": "http://127.0.0.1:9"}
        self.assert_caught(python(code, env={**os.environ, **proxy}), "DNS lookup of api.example.com")

    def test_a_malformed_lookup_is_an_attempt(self):
        done = python("import socket\nsocket.socket(socket.AF_INET, socket.SOCK_DGRAM).sendto(b'x', ('192.0.2.53', 53))")
        self.assert_caught(done, "a malformed packet")

    def test_the_machines_own_name_resolves(self):
        done = python("import socket; print(socket.gethostbyname(socket.gethostname()))")
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_a_grandchild_is_guarded(self):
        code = swallowed("socket.create_connection(('api.example.com', 443))")
        self.assert_caught(guard("sh", "-c", f'"{sys.executable}" -c "{code}"; true'), "api.example.com")

    def test_the_commands_failure_is_kept(self):
        self.assertEqual(python("raise SystemExit(7)").returncode, 7)
        self.assertEqual(python("import os; os.kill(os.getpid(), 9)").returncode, 137)
        self.assertEqual(guard("/nonexistent/command").returncode, 127)

    def test_the_command_keeps_its_surroundings(self):
        env = {**os.environ, "LD_LIBRARY_PATH": "/some/dir", "MARK": "x"}
        done = python(
            "import os, sys; print(os.getuid(), os.getgid(), os.getcwd(), os.environ['LD_LIBRARY_PATH'], os.environ['MARK'], sys.stdin.read())",
            env=env, cwd="/usr", input="in",
        )
        self.assertEqual(done.stdout, f"{os.getuid()} {os.getgid()} /usr /some/dir x in\n", done.stderr)

    def test_no_command(self):
        self.assertEqual(guard().returncode, 125)


if __name__ == "__main__":
    unittest.main()
