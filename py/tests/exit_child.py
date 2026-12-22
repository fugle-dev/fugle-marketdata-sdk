"""Run a script in a child process and check that it exits cleanly (#395, #397)."""
import os
import signal
import subprocess
import sys
import threading
import time

import pytest

PY_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# For a child to start, connect and exit on a slow CI runner.
CHILD_TIMEOUT_S = 30


def press_ctrl_c(proc):
    """Ctrl+C until the child exits. One is not always enough, with or without
    the SDK: CPython can miss it if it arrives just as the main thread starts to
    wait for the non-daemon threads."""
    deadline = time.monotonic() + CHILD_TIMEOUT_S
    while True:
        proc.send_signal(signal.SIGINT)
        try:
            return proc.communicate(timeout=3)
        except subprocess.TimeoutExpired:
            if time.monotonic() > deadline:
                raise


def run_child(script, url, ctrl_c=False):
    """Its exit code, stdout and stderr. ``url`` is its ``sys.argv[1]``."""
    proc = subprocess.Popen(
        [sys.executable, "-c", script, url],
        cwd=PY_DIR,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        first = ""
        if ctrl_c:
            # Ends the readline() should the child get stuck before "up".
            watchdog = threading.Timer(CHILD_TIMEOUT_S, proc.kill)
            watchdog.start()
            first = proc.stdout.readline()
            watchdog.cancel()
            if first != "up\n":
                proc.kill()
                out, err = proc.communicate()
                pytest.fail(f"child not up, stdout: {first + out!r}, stderr: {err}")
            out, err = press_ctrl_c(proc)
        else:
            out, err = proc.communicate(timeout=CHILD_TIMEOUT_S)
    finally:
        # Only still running if something above raised.
        if proc.poll() is None:
            proc.kill()
            proc.communicate()
    return proc.returncode, first + out, err


def assert_clean(result, allowed=(0,)):
    returncode, _, err = result
    assert returncode in allowed, f"exit code {returncode}, stderr: {err}"
    for word in ("Fatal", "Segmentation", "panicked"):
        assert word not in err
