"""A forked child leaves the parent's WebSocket connection alone (#424).

Disconnecting or just dropping the inherited client used to panic and hang
the child, and could end the parent's connection.
"""
import os
import pathlib
import signal
import subprocess
import sys
import time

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
]




def group_members(pgid):
    """The processes of a group, a parent before its children."""
    ps = subprocess.run(["ps", "-Ao", "pid=,pgid=,stat="], capture_output=True, text=True)
    rows = [line.split() for line in ps.stdout.splitlines()]
    return sorted(int(pid) for pid, group, stat in rows if int(group) == pgid and stat[0] != "Z")


def kernel_waits(pid):
    """What each thread of ``pid`` waits for in the kernel. Linux only."""
    lines = []
    for task in sorted(pathlib.Path(f"/proc/{pid}/task").glob("*")):
        found = []
        for name in ("comm", "wchan", "syscall"):
            try:
                found.append(f"{name}={(task / name).read_text().strip()}")
            except OSError as e:
                found.append(f"{name}: {e.strerror}")
        lines.append(f"  thread {task.name}: {' '.join(found)}\n")
    return "".join(lines)


def end_with_stacks(group, log):
    """End the stuck processes of ``group``, each printing its threads' stacks
    to ``log``: ``ws_fork_child.py`` has faulthandler do so on SIGABRT."""
    for pid in group_members(group):
        role = "parent" if pid == group else "forked child"
        log.write(f"\n=== stuck {role} {pid}\n{kernel_waits(pid)}")
        log.flush()
        try:
            os.kill(pid, signal.SIGABRT)
        except ProcessLookupError:
            continue
        # One at a time, or the stacks of two would be mixed.
        deadline = time.monotonic() + 5
        while pid in group_members(group) and time.monotonic() < deadline:
            time.sleep(0.05)
    try:
        os.killpg(group, signal.SIGKILL)
    except (ProcessLookupError, PermissionError):
        pass


def run_scenario(scenario, product, tmp_path, timeout=90):
    """Exit code, output and errors. Fails with the stacks if it is stuck.

    Into files: a forked child left behind would keep a pipe open.
    """
    out, err = tmp_path / "out.txt", tmp_path / "err.txt"
    with out.open("a") as stdout, err.open("a") as stderr:
        program = subprocess.Popen(
            [sys.executable, SCRIPT, scenario, product],
            stdout=stdout,
            stderr=stderr,
            start_new_session=True,
        )
        try:
            program.wait(timeout)
        except subprocess.TimeoutExpired:
            end_with_stacks(program.pid, stderr)
            program.wait()
            pytest.fail(f"{scenario} was stuck for {timeout} s\n{err.read_text()}", pytrace=False)
    return program.returncode, out.read_text(), err.read_text()


@pytest.mark.timeout(120, method="thread")
@pytest.mark.parametrize("product", ["stock", "futopt"])
@pytest.mark.parametrize("scenario", SCENARIOS)
def test_fork(scenario, product, tmp_path):
    code, out, err = run_scenario(scenario, product, tmp_path)
    assert code == 0 and out.strip() == "ok", err
    assert "panicked" not in err, err


def test_a_child_stuck_in_the_fork_is_reported_with_its_stacks(tmp_path):
    with pytest.raises(pytest.fail.Exception) as failed:
        run_scenario("stuck_at_fork", "stock", tmp_path, timeout=5)
    _, parent, child = str(failed.value).split("\n=== stuck ")
    assert parent.startswith("parent ") and "in wait\n" in parent, parent
    assert "ws_loopback.py" in parent, "the parent's other threads too"
    assert child.startswith("forked child "), child
    assert "in fork\n" in child and "threading.py" in child, child
    if sys.platform == "linux":
        assert "wchan=" in parent and "wchan=" in child, failed.value


def test_a_child_its_alarm_kills_prints_its_stacks(tmp_path):
    code, _, err = run_scenario("stuck_in_child", "stock", tmp_path)
    assert code == 1 and f"status {int(signal.SIGALRM)}" in err, err
    assert "in child\n" in err, err
