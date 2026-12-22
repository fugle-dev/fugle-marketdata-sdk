"""The program exits cleanly while a connection is still delivering (#395).

The SDK's own threads used to enter Python while the interpreter was being
finalized, which crashed the process now and then. Each test runs scripts in
child processes against a loopback server that floods them with messages. The
crash tests repeat theirs, as a crash is a matter of timing; the ``atexit``
tests are deterministic.
"""
import os
import signal
import subprocess
import sys
import textwrap
import time
from concurrent.futures import ThreadPoolExecutor

import pytest

from tests.ws_loopback import LoopbackServer

PY_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# For a child to start, connect and exit on a slow CI runner.
CHILD_TIMEOUT_S = 30
RUNS = 20

PRELUDE = textwrap.dedent("""
    import asyncio, atexit, signal, sys, time
    # The tests may run where SIGINT is ignored, which a child inherits.
    signal.signal(signal.SIGINT, signal.default_int_handler)
    count = 0
    def on_message(msg):
        global count
        count += 1
    def wait_for_messages():
        end = time.monotonic() + 15
        while not count and time.monotonic() < end:
            time.sleep(0.01)
        assert count
    SUBSCRIPTION = {"channel": "trades", "symbol": "2330"}
""")

CONNECT = textwrap.dedent("""
    from fugle_marketdata import WebSocketClient
    ws = WebSocketClient(api_key="k", base_url=sys.argv[1]).stock
    ws.on("message", on_message)
    async def connect():
        await ws.connect_async()
        await ws.subscribe_async(SUBSCRIPTION)
""")

# Held in a global, never disconnected.
ASYNC_HELD = CONNECT + textwrap.dedent("""
    asyncio.run(connect())
    wait_for_messages()
""")

SYNC_CTRL_C = CONNECT + textwrap.dedent("""
    ws.connect()
    ws.subscribe(SUBSCRIPTION)
    wait_for_messages()
    print("up", flush=True)
""")

# Awaitables still pending when the loop, and then the program, ends.
PENDING_AWAITABLES = textwrap.dedent("""
    from fugle_marketdata import WebSocketClient
    clients = [WebSocketClient(api_key="k", base_url=sys.argv[1]).stock for _ in range(4)]
    async def main():
        for ws in clients:
            await ws.connect_async()
        for ws in clients:
            for _ in range(4):
                asyncio.ensure_future(ws.measure_latency_async())
        await asyncio.sleep(0)
        if DROP:
            del ws
            clients.clear()
    asyncio.run(main())
""")


@pytest.fixture(scope="module")
def server():
    with LoopbackServer(flood=True) as srv:
        yield srv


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
    proc = subprocess.Popen(
        [sys.executable, "-c", PRELUDE + script, url],
        cwd=PY_DIR,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        first = ""
        if ctrl_c:
            first = proc.stdout.readline()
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


@pytest.mark.timeout(180)
@pytest.mark.parametrize(
    "script, ctrl_c",
    [
        pytest.param(ASYNC_HELD, False, id="async-held"),
        pytest.param(
            SYNC_CTRL_C,
            True,
            id="sync-ctrl-c",
            marks=pytest.mark.skipif(sys.platform == "win32", reason="no SIGINT to a child"),
        ),
        pytest.param("DROP = False" + PENDING_AWAITABLES, False, id="pending-awaitables"),
        pytest.param("DROP = True" + PENDING_AWAITABLES, False, id="pending-awaitables-client-dropped"),
    ],
)
def test_exit_does_not_crash(server, script, ctrl_c):
    with ThreadPoolExecutor(4) as pool:
        results = list(pool.map(lambda _: run_child(script, server.url, ctrl_c), range(RUNS)))
    # Ctrl+C that arrives before the main module has ended is an uncaught
    # KeyboardInterrupt, on which Python ends itself with SIGINT.
    allowed = (0, -signal.SIGINT) if ctrl_c else (0,)
    for result in results:
        assert_clean(result, allowed)


@pytest.mark.timeout(60)
def test_callbacks_stop_at_the_sdk_exit_handler(server):
    """An ``atexit`` handler registered after the import runs before the SDK's
    and still gets callbacks; one registered before it gets none, but can
    disconnect, its new awaitable being resolved."""
    script = (
        textwrap.dedent("""
            def delivered():
                before = count
                time.sleep(0.3)
                return count > before
            async def disconnect():
                await ws.disconnect_async()
            def registered_before_import():
                print("before-import", delivered(), flush=True)
                asyncio.run(disconnect())
                print("disconnected", ws.is_closed(), flush=True)
            atexit.register(registered_before_import)
        """)
        + ASYNC_HELD
        + textwrap.dedent("""
            atexit.register(lambda: print("after-import", delivered(), flush=True))
        """)
    )
    result = run_child(script, server.url)
    assert_clean(result)
    assert result[1].splitlines() == [
        "after-import True",
        "before-import False",
        "disconnected True",
    ]


SLOW_CALLBACK = CONNECT + textwrap.dedent("""
    def slow(msg):
        global count
        count += 1
        if count == 1:
            time.sleep(SLEEP)
            print("callback done", flush=True)
    ws.off("message")
    ws.on("message", slow)
    asyncio.run(connect())
    wait_for_messages()
""")


@pytest.mark.timeout(60)
def test_exit_waits_for_a_running_callback(server):
    result = run_child("SLEEP = 0.4" + SLOW_CALLBACK, server.url)
    assert_clean(result)
    assert "callback done" in result[1]


@pytest.mark.timeout(60)
def test_exit_does_not_wait_forever_for_a_callback(server):
    started = time.monotonic()
    result = run_child("SLEEP = 25" + SLOW_CALLBACK, server.url)
    assert_clean(result)
    assert "callback done" not in result[1]
    assert time.monotonic() - started < 20
