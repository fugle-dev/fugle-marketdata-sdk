"""A blocking `connect()` keeps the program running while its connection
lasts, as 2.x's non-daemon `run_forever` thread did (#383).

Each test runs a script in a child process against a loopback server in this
process, so the script's main module can end while the server keeps sending.
"""
import os
import queue
import signal
import subprocess
import sys
import textwrap
import threading
import time

import pytest

from tests.ws_loopback import InProcessLoopbackServer

PY_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# Long enough for a child process to start and connect on a slow CI runner.
WAIT_S = 15

SUBSCRIPTIONS = {
    "stock": {"channel": "trades", "symbol": "2330"},
    "futopt": {"channel": "trades", "symbol": "TXF1!", "afterHours": True},
}

SCRIPT = textwrap.dedent("""
    import asyncio, gc, sys
    from fugle_marketdata import ReconnectConfig, WebSocketClient

    url, product, mode, reconnect = sys.argv[1:5]
    subscription = %r[product]
    reconnect = {
        "off": ReconnectConfig.disabled(),
        "once": ReconnectConfig(max_attempts=1, initial_delay_ms=100, max_delay_ms=100),
        "default": ReconnectConfig(),
    }[reconnect]
    main_done = False
    reported = set()

    def say(line):
        print(line, flush=True)

    def once(line):
        if line not in reported:
            reported.add(line)
            say(line)

    def on_message(msg):
        if msg.get("event") != "data":
            return
        once("data-after-main" if main_done else "data")
        if mode == "from-callback":
            ws.disconnect()

    def open_client():
        client = WebSocketClient(api_key="test-key", base_url=url, reconnect=reconnect)
        ws = getattr(client, product)
        ws.on("message", on_message)
        ws.on("disconnect", lambda *args: say("disconnect"))
        return client, ws

    if mode == "async":
        async def run():
            _, ws = open_client()
            await ws.connect_async()
            await ws.subscribe_async(subscription)
        asyncio.run(run())
    elif mode == "collected":
        def run():
            _, ws = open_client()
            ws.connect()
            ws.subscribe(subscription)
        run()
        gc.collect()
    else:
        client, ws = open_client()
        ws.connect()
        ws.subscribe(subscription)
        if mode == "disconnect":
            ws.disconnect()
    main_done = True
    say("main-done")
""" % (SUBSCRIPTIONS,))


class Child:
    """The script in a child process, its stdout read line by line."""

    def __init__(self, url, product="stock", mode="leave", reconnect="default"):
        self.proc = subprocess.Popen(
            [sys.executable, "-c", SCRIPT, url, product, mode, reconnect],
            cwd=PY_DIR,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        self.lines = []
        self._queue = queue.Queue()
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.proc.stdout:
            self._queue.put(line.strip())
        self._queue.put(None)

    def wait_line(self, expected, timeout=WAIT_S):
        if expected in self.lines:
            return
        deadline = time.monotonic() + timeout
        while True:
            remaining = deadline - time.monotonic()
            assert remaining > 0, f"no {expected!r} within {timeout}s; got {self.lines}"
            try:
                line = self._queue.get(timeout=remaining)
            except queue.Empty:
                continue
            assert line is not None, f"exited before {expected!r}: {self.lines}\n{self.stderr()}"
            self.lines.append(line)
            if line == expected:
                return

    def wait_exit(self, timeout=WAIT_S):
        try:
            self.proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            pytest.fail(f"still running {timeout}s later; output {self.lines}")
        while True:
            line = self._queue.get(timeout=5)
            if line is None:
                break
            self.lines.append(line)
        return self.proc.returncode

    def stderr(self):
        return self.proc.stderr.read() if self.proc.poll() is not None else ""

    def kill(self):
        if self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait()


def assert_clean_exit(child):
    returncode = child.wait_exit()
    stderr = child.stderr()
    assert returncode == 0, stderr
    assert "Exception ignored" not in stderr, stderr
    assert "Traceback" not in stderr, stderr


@pytest.mark.parametrize("product", ["stock", "futopt"])
def test_keeps_receiving_after_main_ends(product):
    with InProcessLoopbackServer(flood=True) as srv:
        child = Child(srv.url, product)
        try:
            child.wait_line("main-done")
            child.wait_line("data-after-main")
            time.sleep(1)
            assert child.proc.poll() is None, child.stderr()
        finally:
            child.kill()


@pytest.mark.skipif(sys.platform == "win32", reason="SIGINT stands for Ctrl+C on POSIX only")
def test_ctrl_c_ends_the_wait():
    with InProcessLoopbackServer(flood=True) as srv:
        child = Child(srv.url)
        try:
            child.wait_line("data-after-main")
            child.proc.send_signal(signal.SIGINT)
            child.wait_exit()
        finally:
            child.kill()


def test_exits_after_disconnect():
    with InProcessLoopbackServer(flood=True) as srv:
        child = Child(srv.url, mode="disconnect")
        try:
            assert_clean_exit(child)
            assert "disconnect" in child.lines
        finally:
            child.kill()


def test_exits_after_disconnect_from_a_callback():
    with InProcessLoopbackServer(flood=True) as srv:
        child = Child(srv.url, mode="from-callback")
        try:
            assert_clean_exit(child)
            # The `disconnect` callback runs before the program may end.
            assert "disconnect" in child.lines
        finally:
            child.kill()


def test_exits_when_the_server_closes_and_no_reconnect_follows():
    with InProcessLoopbackServer() as srv:
        child = Child(srv.url, reconnect="off")
        try:
            child.wait_line("main-done")
            time.sleep(0.5)
            assert child.proc.poll() is None, child.stderr()
            srv.close_connections(1000, "bye")
            assert_clean_exit(child)
            assert "disconnect" in child.lines
        finally:
            child.kill()


def test_keeps_running_while_reconnecting_and_exits_once_it_gives_up():
    with InProcessLoopbackServer() as srv:
        child = Child(srv.url, reconnect="once")
        try:
            child.wait_line("main-done")
            srv.refuse_connections()
            srv.drop_connections()
            assert_clean_exit(child)
            assert srv.connections_accepted >= 2  # the reconnect attempt
        finally:
            child.kill()


def test_exits_once_the_client_is_collected():
    with InProcessLoopbackServer(flood=True) as srv:
        child = Child(srv.url, mode="collected")
        try:
            assert_clean_exit(child)
        finally:
            child.kill()


def test_async_connect_leaves_the_program_lifetime_to_the_event_loop():
    with InProcessLoopbackServer() as srv:
        child = Child(srv.url, mode="async")
        try:
            child.wait_line("main-done")
            child.wait_exit()
        finally:
            child.kill()
