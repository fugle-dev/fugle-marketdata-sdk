"""A forked child leaves the parent's WebSocket connection alone (#424).

Disconnecting or just dropping the inherited client used to panic and hang
the child, and could end the parent's connection.
"""
import os
import pathlib
import subprocess
import sys

import pytest

SCRIPT = str(pathlib.Path(__file__).with_name("ws_fork_child.py"))

pytestmark = pytest.mark.skipif(not hasattr(os, "fork"), reason="no os.fork")

SCENARIOS = [
    "child_calls",
    "exits",
    "reconnects_in_child",
    "async_parent",
    "busy_parent",
    "connecting_parent",
    "reconnecting_parent",
    "first_connect_in_flight",
]


@pytest.mark.timeout(120, method="thread")
@pytest.mark.parametrize("product", ["stock", "futopt"])
@pytest.mark.parametrize("scenario", SCENARIOS)
def test_fork(scenario, product):
    done = subprocess.run(
        [sys.executable, SCRIPT, scenario, product], capture_output=True, text=True, timeout=90
    )
    assert done.returncode == 0 and done.stdout.strip() == "ok", done.stderr
    assert "panicked" not in done.stderr, done.stderr
