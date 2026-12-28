"""Ctrl+C while a blocking WebSocket ``connect()`` or ``with`` waits raises
``KeyboardInterrupt`` at once and leaves no connection behind (#498).

It used to take effect only once the server had answered or the attempt had
timed out, whose error was raised first.

The client runs in a child process, which is what gets the Ctrl+C. The server
runs here, so that what is still open is read from its side, while the child
is alive.
"""
import os
import signal
import socket
import subprocess
import sys
import tempfile
import textwrap
import threading
import time

import pytest

from tests.exit_child import (
    CHILD_TIMEOUT_S,
    END_ON_ERROR,
    HEED_CTRL_C,
    OWN_CONSOLE,
    PY_DIR,
    Keyboard,
    assert_clean,
)
from tests.ws_loopback import (
    PANIC_ENV,
    SILENT_API_KEY,
    InProcessLoopbackServer,
    is_debug_build,
)

pytestmark = pytest.mark.timeout(120, method="thread")

needs_fork = pytest.mark.skipif(sys.platform == "win32", reason="no fork")

# How a program that Ctrl+C ended exits; on Windows, STATUS_CONTROL_C_EXIT.
INTERRUPTED_EXIT = 0xC000013A if sys.platform == "win32" else -signal.SIGINT

PRODUCTS = ["stock", "futopt"]
HOWS = ["connect", "with"]

# How soon the exception has to come: far less than AUTH_TIMEOUT_MS, and enough
# for a slow CI runner.
PROMPT_S = 5
AUTH_TIMEOUT_MS = 15000

# `check()` lets the test look at the server while the child is alive.
CLIENT = HEED_CTRL_C + END_ON_ERROR + textwrap.dedent("""
    import os, signal, subprocess, sys, threading, time
    from fugle_marketdata import MarketDataError, ReconnectConfig, WebSocketClient
    url, product, how, key = sys.argv[1:5]

    def make(reconnect=None, **kwargs):
        kwargs.setdefault("auth_timeout_ms", %d)
        return WebSocketClient(
            api_key=key, base_url=url, reconnect=reconnect or ReconnectConfig.disabled(), **kwargs
        )

    def say(*args):
        print(*args, flush=True)

    def check(*args):
        say(*args)
        sys.stdin.readline()

    def enter(ws):
        if how == "with":
            with ws:
                say("the block ran")
        else:
            ws.connect()

    def attempt(ws):
        # What the attempt raised.
        try:
            enter(ws)
            return "returned"
        except MarketDataError as e:
            return "%%s %%s" %% (type(e).__name__, getattr(e, "code", None))
        except BaseException as e:
            assert e.__context__ is None
            return type(e).__name__

    def threads():
        # Of the process, not only those Python knows.
        if sys.platform == "linux":
            return len(os.listdir("/proc/self/task"))
        if sys.platform == "win32":
            return 0  # not counted: Windows adds threads of its own
        out = subprocess.run(["ps", "-M", "-p", str(os.getpid())], stdout=subprocess.PIPE)
        return len(out.stdout.splitlines()) - 1

    def settled(before):
        # The threads end by themselves; how soon is up to the scheduler.
        deadline = time.monotonic() + 5
        while threads() > before and time.monotonic() < deadline:
            time.sleep(0.02)
        return threads() <= before

    client = make()
    ws = getattr(client, product)
""" % AUTH_TIMEOUT_MS)

INTERRUPTED = CLIENT + textwrap.dedent("""
    before = threads()
    for _ in range(2):  # the same client, again at once
        say("connecting")
        outcome = attempt(ws)
        check(outcome, ws.is_connected(), ws.is_closed())
    say("threads back", settled(before))
""")


class Child:
    def __init__(self, script, url, product="stock", how="connect", key=SILENT_API_KEY, env=None):
        self._stderr = tempfile.TemporaryFile("w+")
        self.proc = subprocess.Popen(
            [sys.executable, "-c", script, url, product, how, key],
            cwd=PY_DIR,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=self._stderr,
            text=True,
            **OWN_CONSOLE,
        )
        # Ends a read should the child be stuck.
        self._watchdog = threading.Timer(CHILD_TIMEOUT_S * 2, self.proc.kill)
        self._watchdog.start()
        self._keyboard = Keyboard(self.proc)

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self._watchdog.cancel()
        if self.proc.poll() is None:
            self.proc.kill()
        self.proc.wait()
        self._keyboard.close()
        self.proc.stdin.close()
        self.proc.stdout.close()
        self._stderr.close()

    def stderr(self):
        self._stderr.seek(0)
        return self._stderr.read()

    def line(self):
        line = self.proc.stdout.readline()
        if not line:
            pytest.fail(f"the child ended, stderr: {self.stderr()}")
        return line.rstrip("\n")

    def interrupt(self):
        """Ctrl+C, once the client surely waits."""
        time.sleep(0.2)
        self.ctrl_c()

    def ctrl_c(self):
        self._keyboard.ctrl_c()
        self._interrupted = time.monotonic()

    def prompt_line(self):
        line = self.line()
        assert time.monotonic() - self._interrupted < PROMPT_S, line
        return line

    def go_on(self):
        self.proc.stdin.write("\n")
        self.proc.stdin.flush()

    def finish(self, allowed=(0,)):
        # Not communicate(), which misses what line() has read ahead.
        out = self.proc.stdout.read()
        self.proc.wait()
        assert_clean((self.proc.returncode, out, self.stderr()), allowed)
        return out.splitlines()


def wait_until(predicate, what):
    deadline = time.monotonic() + CHILD_TIMEOUT_S
    while not predicate():
        assert time.monotonic() < deadline, f"no {what}"
        time.sleep(0.01)


def wait_closed(server):
    """Soon, and not by the child's exit: it is waiting for `go_on()`."""
    deadline = time.monotonic() + PROMPT_S
    while server.open_connections:
        assert time.monotonic() < deadline, "the connection is still open"
        time.sleep(0.01)


class NoUpgradeServer:
    """Accepts connections and reads the HTTP upgrade without ever answering."""

    def __init__(self):
        self.reached = 0
        self.open_connections = 0
        self._listener = socket.create_server(("127.0.0.1", 0))
        self.url = f"ws://127.0.0.1:{self._listener.getsockname()[1]}"
        threading.Thread(target=self._accept, daemon=True).start()

    def _accept(self):
        while True:
            try:
                connection, _ = self._listener.accept()
            except OSError:
                return
            self.open_connections += 1
            threading.Thread(target=self._read, args=(connection,), daemon=True).start()

    def _read(self, connection):
        with connection:
            try:
                connection.recv(65536)
                self.reached += 1
                while connection.recv(65536):
                    pass
            except OSError:
                pass
        self.open_connections -= 1

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self._listener.close()


@pytest.fixture
def server():
    with InProcessLoopbackServer() as srv:
        yield srv


@pytest.fixture
def debug_env():
    """The environment of a child that waits 200 ms at a site."""
    if not is_debug_build():
        pytest.skip("release build: no test sites")
    return lambda site: dict(os.environ, **{PANIC_ENV: site})


@pytest.mark.parametrize("product", PRODUCTS)
@pytest.mark.parametrize("how", HOWS)
def test_ctrl_c_while_the_server_does_not_answer_auth(server, product, how):
    with Child(INTERRUPTED, server.url, product, how) as child:
        for attempt in (1, 2):
            assert child.line() == "connecting"
            wait_until(lambda: len(server.auth_data) == attempt, "auth")
            child.interrupt()
            assert child.prompt_line() == "KeyboardInterrupt False True"
            wait_closed(server)
            child.go_on()
        assert child.finish() == ["threads back True"]
    assert server.connections_accepted == 2


@pytest.mark.parametrize("product", PRODUCTS)
@pytest.mark.parametrize("how", HOWS)
def test_ctrl_c_while_the_connection_opens(product, how):
    with NoUpgradeServer() as server, Child(INTERRUPTED, server.url, product, how) as child:
        for attempt in (1, 2):
            assert child.line() == "connecting"
            wait_until(lambda: server.reached == attempt, "upgrade request")
            child.interrupt()
            assert child.prompt_line() == "KeyboardInterrupt False True"
            wait_closed(server)
            child.go_on()
        assert child.finish() == ["threads back True"]


@pytest.mark.parametrize("product", PRODUCTS)
@pytest.mark.parametrize("how", HOWS)
def test_connects_right_after_ctrl_c(server, product, how):
    script = CLIENT + textwrap.dedent("""
        called = threading.Event()
        def disconnected(*_):
            say("disconnect")
            called.set()
        ws.on("disconnect", disconnected)
        say(attempt(ws))
        client.set_credentials(api_key="good")
        ws.connect()
        called.wait(10)  # or it may be removed before it has run
        ws.off("disconnect")
        check("connected", ws.is_connected())
        ws.disconnect()
    """)
    with Child(script, server.url, product, how) as child:
        wait_until(lambda: server.auth_data, "auth")
        child.interrupt()
        # The callback runs on its own thread, as after a `disconnect()` from
        # another one.
        lines = sorted(child.prompt_line() for _ in range(3))
        assert lines == ["KeyboardInterrupt", "connected True", "disconnect"]
        wait_until(lambda: server.open_connections == 1, "close of the first")
        child.go_on()
        child.finish()


@pytest.mark.parametrize("how", HOWS)
def test_ctrl_c_uncaught_ends_the_program(server, how):
    with Child(CLIENT + "enter(ws)\n", server.url, how=how) as child:
        wait_until(lambda: server.auth_data, "auth")
        child.interrupt()
        child.finish(allowed=(INTERRUPTED_EXIT,))
        assert time.monotonic() - child._interrupted < PROMPT_S


@pytest.mark.parametrize("how", HOWS)
@pytest.mark.parametrize("site", ["ws_slow_settle", "ws_slow_release"])
def test_ctrl_c_as_the_connect_succeeds(server, debug_env, site, how):
    """The server has accepted the credentials, but the call has not returned."""
    script = CLIENT + textwrap.dedent("""
        ws.on("authenticated", lambda *_: None)
        before = threads()
        raised = attempt(ws)
        check(raised, ws.is_connected(), ws.is_closed())
        say("threads back", settled(before))
    """)
    with Child(script, server.url, how=how, key="good", env=debug_env(site)) as child:
        wait_until(lambda: server.auth_data, "auth")
        time.sleep(0.05)
        child.ctrl_c()
        assert child.line() == "KeyboardInterrupt False True"
        wait_closed(server)
        child.go_on()
        assert child.finish() == ["threads back True"]


@pytest.mark.skipif(sys.platform == "win32", reason="no setitimer")
@pytest.mark.parametrize("how", HOWS)
def test_ctrl_c_at_any_moment_leaves_no_connection(server, how):
    """Either the call returned, connected, or it raised and nothing is left."""
    script = CLIENT + textwrap.dedent("""
        import random, statistics
        random.seed(498)
        signal.signal(signal.SIGALRM, signal.default_int_handler)
        def connect():
            started = time.monotonic()
            ws.connect() if how == "connect" else ws.__enter__()
            return time.monotonic() - started
        def timed():
            took = connect()
            ws.disconnect()
            return took
        # The signals are spread over twice the time a connect takes, as last
        # measured: the first is slower, and so is a busy machine.
        took = [timed() for _ in range(10)]
        interrupted = left_open = 0
        deadline = time.monotonic() + 30
        while interrupted < 30 and time.monotonic() < deadline:
            returned = None
            try:
                spread = 2 * statistics.median(took[-10:])
                signal.setitimer(signal.ITIMER_REAL, random.uniform(0.00001, spread))
                returned = connect()
                time.sleep(10)  # until the signal
            except KeyboardInterrupt:
                pass
            if returned is None:
                interrupted += 1
                left_open += ws.is_connected()
            else:
                assert ws.is_connected()
                took.append(returned)
            ws.disconnect()
        # One that comes between the return of the call and the next line
        # looks the same from here. That takes about a microsecond.
        check("ok" if interrupted and left_open <= 3 else (interrupted, left_open))
    """)
    with Child(script, server.url, how=how, key="good") as child:
        assert child.line() == "ok"
        wait_closed(server)
        child.go_on()
        child.finish()


@pytest.mark.parametrize("product", PRODUCTS)
def test_the_keepalive_thread_is_not_started_on_the_main_thread(server, product):
    """A handler that raises within ``Thread.start()`` can leave a lock of
    ``threading`` held, and the program then never ends. Handlers run on the
    main thread only."""
    script = CLIENT + textwrap.dedent("""
        started_on_main = []
        start = threading.Thread.start
        def recorded(self):
            if "keepalive" in self.name:
                on_main = threading.get_ident() == threading.main_thread().ident
                started_on_main.append(on_main)
            start(self)
        threading.Thread.start = recorded
        ws.connect()
        ws.disconnect()
        say(started_on_main)
    """)
    with Child(script, server.url, product, key="good") as child:
        assert child.finish() == ["[False]"]


@pytest.mark.parametrize("how", HOWS)
def test_ctrl_c_while_waiting_for_a_reconnect(server, how):
    """The connection whose automatic reconnect the call waits for is closed
    too: nothing connects once the exception was raised."""
    script = CLIENT + textwrap.dedent("""
        client = make(ReconnectConfig(max_attempts=5, initial_delay_ms=1500, max_delay_ms=1500))
        ws = getattr(client, product)
        lost = threading.Event()
        ws.on("disconnect", lambda *_: lost.set())
        before = threads()
        ws.connect()
        check("connected")
        lost.wait(10)
        say("connecting")
        raised = attempt(ws)
        check(raised, ws.is_connected(), ws.is_closed())
        say("threads back", settled(before))
        ws.connect()
        say("again", ws.is_connected())
        ws.disconnect()
    """)
    with Child(script, server.url, how=how, key="good") as child:
        assert child.line() == "connected"
        server.drop_connections()
        child.go_on()
        assert child.line() == "connecting"
        child.interrupt()
        assert child.prompt_line() == "KeyboardInterrupt False True"
        time.sleep(2)  # past the delay before the reconnect
        assert server.connections_accepted == 1
        child.go_on()
        assert child.finish() == ["threads back True", "again True"]


@pytest.mark.parametrize("how", HOWS)
def test_handler_that_raises_something_else(server, how):
    script = CLIENT + textwrap.dedent("""
        class Stop(BaseException):
            pass
        stop = Stop()
        def handler(*_):
            raise stop
        signal.signal(signal.SIGINT, handler)
        try:
            enter(ws)
        except Stop as e:
            check(e is stop, ws.is_connected())
    """)
    with Child(script, server.url, how=how) as child:
        wait_until(lambda: server.auth_data, "auth")
        child.interrupt()
        assert child.prompt_line() == "True False"
        wait_closed(server)
        child.go_on()
        child.finish()


def test_handler_that_returns_does_not_end_the_wait(server):
    script = CLIENT + textwrap.dedent("""
        signal.signal(signal.SIGINT, lambda *_: say("handled"))
        client = make(auth_timeout_ms=2000)
        ws = getattr(client, product)
        started = time.monotonic()
        outcome = attempt(ws)
        say(outcome.split()[0], time.monotonic() - started > 1.9)
    """)
    with Child(script, server.url) as child:
        wait_until(lambda: server.auth_data, "auth")
        child.interrupt()
        assert child.prompt_line() == "handled"
        assert child.finish() == ["TimeoutError True"]


@pytest.mark.parametrize("site", [None, "ws_slow_settle"])
def test_handler_that_disconnects(server, request, site):
    """``connect()`` raises as when another thread disconnects, also when the
    server has just accepted the credentials."""
    env = request.getfixturevalue("debug_env")(site) if site else None
    script = CLIENT + textwrap.dedent("""
        def handler(*_):
            ws.disconnect()
            say("disconnected")
        signal.signal(signal.SIGINT, handler)
        outcome = attempt(ws)
        check(outcome, ws.is_connected(), ws.is_closed())
    """)
    with Child(script, server.url, key="good" if site else SILENT_API_KEY, env=env) as child:
        wait_until(lambda: server.auth_data, "auth")
        time.sleep(0.05 if site else 0.2)
        child.ctrl_c()
        assert child.line() == "disconnected"
        assert child.line() == "WebSocketError 2010 False True"
        wait_closed(server)
        child.go_on()
        child.finish()


def test_handler_that_disconnects_and_connects_again(server):
    """The interrupted call raises; the handler's connection stays."""
    script = CLIENT + textwrap.dedent("""
        def handler(*_):
            ws.disconnect()
            client.set_credentials(api_key="good")
            ws.connect()
        signal.signal(signal.SIGINT, handler)
        outcome = attempt(ws)
        check(outcome, ws.is_connected())
        ws.disconnect()
    """)
    with Child(script, server.url) as child:
        wait_until(lambda: server.auth_data, "auth")
        child.interrupt()
        assert child.prompt_line() == "WebSocketError 2010 True"
        wait_until(lambda: server.open_connections == 1, "close of the first")
        child.go_on()
        child.finish()


def test_handler_that_disconnects_after_the_attempt_failed(server):
    """The attempt times out while the handler runs."""
    script = CLIENT + textwrap.dedent("""
        client = make(auth_timeout_ms=1000)
        ws = getattr(client, product)
        def handler(*_):
            time.sleep(1.5)
            ws.disconnect()
            say("disconnected")
        signal.signal(signal.SIGINT, handler)
        say(attempt(ws).split()[0], ws.is_connected())
    """)
    with Child(script, server.url) as child:
        wait_until(lambda: server.auth_data, "auth")
        child.interrupt()
        assert child.prompt_line() == "disconnected"
        assert child.finish() == ["TimeoutError False"]


def test_a_connect_on_another_thread_is_not_interrupted(server):
    script = CLIENT + textwrap.dedent("""
        client = make(auth_timeout_ms=2000)
        ws = getattr(client, product)
        outcomes = []
        thread = threading.Thread(target=lambda: outcomes.append(attempt(ws)))
        thread.start()
        try:
            while True:
                time.sleep(0.05)
        except KeyboardInterrupt:
            say("main interrupted", outcomes)
        thread.join()
        say(outcomes[0].split()[0])
    """)
    with Child(script, server.url) as child:
        wait_until(lambda: server.auth_data, "auth")
        child.interrupt()
        assert child.prompt_line() == "main interrupted []"
        assert child.finish() == ["TimeoutError"]


@needs_fork
@pytest.mark.parametrize("raises", [False, True], ids=["returns", "raises"])
def test_handler_that_forks(server, raises):
    """The child process has none of the threads that connect: its call raises,
    its client can connect, and the parent's attempt goes on."""
    script = CLIENT + textwrap.dedent("""
        client = make(auth_timeout_ms=3000)
        ws = getattr(client, product)
        forked = []
        class Raised(Exception):
            pass
        def handler(*_):
            forked.append(os.fork())
            if not forked[0]:
                signal.alarm(10)
                if RAISES:
                    raise Raised
        signal.signal(signal.SIGINT, handler)
        outcome = attempt(ws)
        if not forked[0]:
            client.set_credentials(api_key="good")
            ws.connect()
            say("child", outcome.split()[0], ws.is_connected())
            ws.disconnect()
            os._exit(0)
        say("parent", outcome.split()[0], os.waitpid(forked[0], 0)[1])
    """).replace("RAISES", str(raises))
    with Child(script, server.url) as child:
        wait_until(lambda: server.auth_data, "auth")
        child.interrupt()
        lines = child.finish()
    assert lines == [
        f"child {'Raised' if raises else 'ConnectionError'} True",
        "parent TimeoutError 0",
    ]


@needs_fork
@pytest.mark.parametrize("raises", [False, True], ids=["returns", "raises"])
@pytest.mark.parametrize("stage", ["auth", "callback"])
def test_handler_that_forks_and_connects_in_the_child(server, stage, raises):
    """The child's own connection stays, whatever its interrupted call raises:
    while the server checks the credentials, and while the ``authenticated``
    callback runs."""
    script = CLIENT + textwrap.dedent("""
        client = make(auth_timeout_ms=3000)
        ws = getattr(client, product)
        parent = os.getpid()
        forked = []
        release = threading.Event()
        def authenticated(*_):
            if os.getpid() == parent:
                say("in the callback")
                release.wait(20)
        ws.on("authenticated", authenticated)
        class Raised(Exception):
            pass
        def handler(*_):
            forked.append(os.fork())
            if forked[0]:
                release.set()
                return
            signal.alarm(10)
            client.set_credentials(api_key="good")
            ws.connect()
            if RAISES:
                raise Raised
        signal.signal(signal.SIGINT, handler)
        outcome = attempt(ws)
        if not forked[0]:
            say("child", outcome.split()[0], ws.is_connected())
            ws.disconnect()
            os._exit(0)
        status = os.waitpid(forked[0], 0)[1]
        say("parent", outcome.split()[0], status, ws.is_connected())
        ws.disconnect()
    """).replace("RAISES", str(raises))
    key = SILENT_API_KEY if stage == "auth" else "good"
    with Child(script, server.url, key=key) as child:
        if stage == "callback":
            assert child.line() == "in the callback"
        wait_until(lambda: server.auth_data, "auth")
        child.interrupt()
        lines = child.finish()
    assert lines == [
        f"child {'Raised' if raises else 'ConnectionError'} True",
        "parent TimeoutError 0 False" if stage == "auth" else "parent returned 0 True",
    ]
