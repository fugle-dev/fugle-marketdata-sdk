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
    "scenario", ["distinct_symbols", "busy_parent", "child_drops_client", "first_request_in_flight"]
)
def test_fork(scenario):
    done = subprocess.run(
        [sys.executable, SCRIPT, scenario], capture_output=True, text=True, timeout=90
    )
    assert done.returncode == 0 and done.stdout.strip() == "ok", done.stderr
