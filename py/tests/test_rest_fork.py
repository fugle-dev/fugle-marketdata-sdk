"""A forked child does not share the parent's REST connections (#414).

It used to reuse the parent's pooled sockets, so a response could reach the
wrong process: the data of another symbol, with no error.
"""
import os
import pathlib
import subprocess
import sys

import pytest

SCRIPT = str(pathlib.Path(__file__).with_name("fork_child.py"))

pytestmark = pytest.mark.skipif(not hasattr(os, "fork"), reason="no os.fork")


@pytest.mark.timeout(120, method="thread")
@pytest.mark.parametrize(
    "scenario, host",
    [
        ("distinct_symbols", "127.0.0.1"),
        ("busy_parent", "127.0.0.1"),
        ("child_drops_client", "127.0.0.1"),
        ("interrupted_call", "127.0.0.1"),
        # A name is looked up on a thread of the SDK's, an address is not
        # (#444). Not `busy_parent`: it forks during the first lookup of the
        # process, which macOS's `getaddrinfo` does not survive in the child.
        ("distinct_symbols", "localhost"),
        ("child_drops_client", "localhost"),
        ("interrupted_call", "localhost"),
    ],
)
def test_fork(scenario, host):
    done = subprocess.run(
        [sys.executable, SCRIPT, scenario, host], capture_output=True, text=True, timeout=90
    )
    assert done.returncode == 0 and done.stdout.strip() == "ok", done.stderr
