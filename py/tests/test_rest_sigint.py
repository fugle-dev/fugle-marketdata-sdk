"""Ctrl+C during a blocking REST call raises ``KeyboardInterrupt`` (#439).

It used to raise the SDK's ``ConnectionError`` first ("Interrupted system
call"), which a program that retries on ``MarketDataError`` took for a network
failure; or to wait for the server, while a body or a TLS handshake was under
way.

The servers here hold a request where it is until the test releases it, so a
call that waits for its answer fails the test, however slow the machine is.
"""
import json
import random
import signal
import socket
import subprocess
import sys
import textwrap
import threading
import time
from concurrent.futures import ThreadPoolExecutor

import pytest

from tests.exit_child import (
    CHILD_TIMEOUT_S,
    HEED_CTRL_C,
    OWN_CONSOLE,
    PY_DIR,
    Keyboard,
    assert_clean,
    run_child,
)
from tests.rest_loopback import RestLoopbackServer

pytestmark = pytest.mark.timeout(120, method="thread")

posix_only = pytest.mark.skipif(
    sys.platform == "win32", reason="no fork, setitimer, SIGWINCH or SIGCHLD"
)

QUOTE = {"symbol": "2330"}
BODY = json.dumps(QUOTE).encode()
HEADER = b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\nConnection: close\r\n\r\n" % len(BODY)

CLIENT = HEED_CTRL_C + textwrap.dedent("""
    import signal, sys, threading, time
    from fugle_marketdata import MarketDataError, RestClient
    client = RestClient(api_key="k", base_url=sys.argv[1])
""")

CALL = textwrap.dedent("""
    try:
        print("returned", client.stock.intraday.quote("2330"), flush=True)
    except MarketDataError as e:
        print("MarketDataError", e, flush=True)
    except KeyboardInterrupt as e:
        print("KeyboardInterrupt", e.__context__, flush=True)
""")


class StallingServer:
    """Takes one connection up to ``stage`` ("header", "body" or "tls") and
    holds it there until ``release`` is set."""

    def __init__(self, stage):
        self.stage = stage
        self.reached = threading.Event()
        self.release = threading.Event()
        self._listener = socket.create_server(("127.0.0.1", 0))
        scheme = "https" if stage == "tls" else "http"
        self.url = f"{scheme}://127.0.0.1:{self._listener.getsockname()[1]}"
        threading.Thread(target=self._serve, daemon=True).start()

    def _serve(self):
        connection, _ = self._listener.accept()
        with connection:
            connection.recv(65536)  # the request, or the TLS ClientHello
            answer = HEADER + BODY
            if self.stage == "body":
                sent = len(HEADER) + 3
                connection.sendall(answer[:sent])
                answer = answer[sent:]
            self.reached.set()
            self.release.wait(CHILD_TIMEOUT_S * 2)
            try:
                if self.stage != "tls":
                    connection.sendall(answer)
            except OSError:
                pass  # the client has gone

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.release.set()
        self._listener.close()


def start(script, url):
    return subprocess.Popen(
        [sys.executable, "-c", script, url],
        cwd=PY_DIR,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        **OWN_CONSOLE,
    )


def finish(proc):
    try:
        out, err = proc.communicate(timeout=CHILD_TIMEOUT_S)
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.communicate()
    return proc.returncode, out, err


def interrupt(proc, server):
    """Ctrl+C once the call waits at the server's stage."""
    assert server.reached.wait(CHILD_TIMEOUT_S)
    time.sleep(0.2)  # from the server's side to the client's next read
    keyboard = Keyboard(proc)
    keyboard.ctrl_c()
    keyboard.close()


@pytest.mark.parametrize("stage", ["header", "body", "tls"])
def test_ctrl_c_raises_keyboard_interrupt(stage):
    with StallingServer(stage) as server:
        proc = start(CLIENT + CALL, server.url)
        interrupt(proc, server)
        # The server still holds the request, which does not hold up the exit.
        result = finish(proc)
    assert_clean(result)
    assert result[1] == "KeyboardInterrupt None\n"


@pytest.mark.parametrize("stage", ["header", "body"])
def test_handler_that_does_not_raise_leaves_the_call_alone(stage):
    script = (
        CLIENT
        + 'signal.signal(signal.SIGINT, lambda *_: print("handled", flush=True))\n'
        + CALL
    )
    with StallingServer(stage) as server:
        proc = start(script, server.url)
        interrupt(proc, server)
        watchdog = threading.Timer(CHILD_TIMEOUT_S, proc.kill)
        watchdog.start()
        first = proc.stdout.readline()  # it runs during the wait
        watchdog.cancel()
        server.release.set()
        result = finish(proc)
    assert_clean(result)
    assert first + result[1] == f"handled\nreturned {QUOTE}\n"


@posix_only
def test_signals_that_arrive_together_leave_the_call_alone():
    """Linux gives a signal to another thread while the main one has yet to
    handle the last, and so interrupted the request itself on its thread."""
    script = (
        CLIENT
        + "signal.signal(signal.SIGWINCH, lambda *_: None)\n"
        + "signal.signal(signal.SIGCHLD, lambda *_: None)\n"
        + CALL
    )
    with StallingServer("header") as server:
        proc = start(script, server.url)
        assert server.reached.wait(CHILD_TIMEOUT_S)
        time.sleep(0.2)
        for _ in range(200):
            proc.send_signal(signal.SIGWINCH)
            proc.send_signal(signal.SIGCHLD)
            time.sleep(0.002)
        server.release.set()
        result = finish(proc)
    assert_clean(result)
    assert result[1] == f"returned {QUOTE}\n"


def test_call_on_another_thread_is_not_interrupted():
    """Python handles signals on the main thread only."""
    script = CLIENT + textwrap.dedent("""
        results = []
        thread = threading.Thread(
            target=lambda: results.append(client.stock.intraday.quote("2330"))
        )
        thread.start()
        try:
            time.sleep(60)
        except KeyboardInterrupt:
            print("interrupted", flush=True)
        thread.join()
        print(results)
    """)
    with StallingServer("header") as server:
        proc = start(script, server.url)
        interrupt(proc, server)
        watchdog = threading.Timer(CHILD_TIMEOUT_S, proc.kill)
        watchdog.start()
        first = proc.stdout.readline()
        watchdog.cancel()
        server.release.set()
        result = finish(proc)
    assert_clean(result)
    assert first + result[1] == f"interrupted\n[{QUOTE}]\n"


@posix_only
@pytest.mark.parametrize("child_raises", [False, True], ids=["returns", "raises"])
def test_handler_that_forks(child_raises):
    """The thread that sends the request is not in the child, whose call used
    to wait for it forever. Its later calls work, and so does the parent's."""
    script = CLIENT + textwrap.dedent("""
        import os
        forked = []
        class Raised(Exception):
            pass
        def handler(*_):
            forked.append(os.fork())
            if not forked[0]:
                signal.alarm(10)
                if CHILD_RAISES:
                    raise Raised
        signal.signal(signal.SIGINT, handler)
        try:
            outcome = client.stock.intraday.quote("held")
        except Exception as e:
            outcome = type(e).__name__
        if not forked[0]:
            again = client.stock.intraday.quote("child")
            print("child", outcome, again, flush=True)
            os._exit(0)
        print("parent", outcome, os.waitpid(forked[0], 0)[1])
    """).replace("CHILD_RAISES", str(child_raises))
    reached = threading.Event()
    release = threading.Event()

    def before_reply(path):
        if path.endswith("child"):
            release.set()
        else:
            reached.set()
            release.wait(15)

    with RestLoopbackServer(200, QUOTE, before_reply=before_reply) as server:
        proc = start(script, server.url)
        assert reached.wait(CHILD_TIMEOUT_S)
        time.sleep(0.2)
        proc.send_signal(signal.SIGINT)
        result = finish(proc)
    assert_clean(result)
    outcome = "Raised" if child_raises else "ConnectionError"
    assert result[1].splitlines() == [f"child {outcome} {QUOTE}", f"parent {QUOTE} 0"]


# Calls every blocking REST method, found through the client's properties.
EVERY_METHOD = CLIENT + textwrap.dedent("""
    import builtins, inspect
    def methods(obj, path):
        for name in dir(type(obj)):
            if name.startswith("_"):
                continue
            value = getattr(obj, name)
            if inspect.isgetsetdescriptor(getattr(type(obj), name)):
                if not hasattr(builtins, type(value).__name__):
                    yield from methods(value, path + [name])
            elif path and len(path) == 2 and not name.endswith("_async"):
                yield ".".join(path + [name]), value
    NUMBERS = ("period", "fast", "slow", "signal")
    for name, method in methods(client, []):
        args = [
            5 if p.name.endswith(NUMBERS) else "FUTURE" if p.name == "type" else "x"
            for p in inspect.signature(method).parameters.values()
            if p.kind is p.POSITIONAL_OR_KEYWORD
        ]
        try:
            method(*args)
            outcome = "returned"
        except KeyboardInterrupt:
            outcome = "KeyboardInterrupt"
        except Exception as e:
            outcome = repr(e)
        print(name, outcome, flush=True)
""")


def test_every_blocking_method():
    done = threading.Event()
    ready = threading.Event()
    keyboard = []

    def before_reply(_path):
        ready.wait(CHILD_TIMEOUT_S)
        time.sleep(0.02)
        keyboard[0].ctrl_c()
        done.wait(CHILD_TIMEOUT_S * 2)

    with RestLoopbackServer(200, QUOTE, before_reply=before_reply) as server:
        child = start(EVERY_METHOD, server.url)
        keyboard.append(Keyboard(child))
        ready.set()
        try:
            result = finish(child)
        finally:
            done.set()
            keyboard[0].close()
    assert_clean(result)
    outcomes = dict(line.split(" ", 1) for line in result[1].splitlines())
    assert len(outcomes) == 32, sorted(outcomes)
    assert set(outcomes.values()) == {"KeyboardInterrupt"}, outcomes


# The interrupted request goes on in the background: its answer comes about
# when the interpreter is finalized, or never.
INTERRUPTED = textwrap.dedent("""
    signal.signal(signal.SIGALRM, signal.default_int_handler)
    def interrupted():
        signal.setitimer(signal.ITIMER_REAL, 0.02)
        try:
            client.stock.intraday.quote("slow")
            time.sleep(60)
        except KeyboardInterrupt:
            print("interrupted", flush=True)
""")

AT_THE_END = CLIENT + INTERRUPTED + "interrupted()\n"
SEVERAL = CLIENT + INTERRUPTED + "for _ in range(3): interrupted()\n"
IN_EXIT_HANDLER = (
    "import atexit\natexit.register(lambda: interrupted())\n" + CLIENT + INTERRUPTED
)


@posix_only
@pytest.mark.parametrize(
    "script, count",
    [
        pytest.param(AT_THE_END, 1, id="at-the-end"),
        pytest.param(SEVERAL, 3, id="several"),
        pytest.param(IN_EXIT_HANDLER, 1, id="in-atexit"),
    ],
)
def test_exit_with_an_interrupted_request_under_way(script, count):
    # A call notices the signal about 0.1 s after it was made.
    def before_reply(_path):
        time.sleep(random.uniform(0.1, 0.2))

    with RestLoopbackServer(200, QUOTE, before_reply=before_reply) as server:
        with ThreadPoolExecutor(4) as pool:
            results = list(pool.map(lambda _: run_child(script, server.url), range(20)))
    for result in results:
        assert_clean(result)
        assert result[1] == "interrupted\n" * count


def test_call_while_the_interpreter_is_finalized():
    """Nothing can be imported any more by the time ``__del__`` runs here."""
    script = CLIENT + textwrap.dedent("""
        import os
        class AtTheEnd:
            def __del__(self, quote=client.stock.intraday.quote, sys=sys, write=os.write):
                assert sys.meta_path is None
                try:
                    outcome = quote("2330")
                except BaseException as e:
                    outcome = repr(e)
                write(1, str(outcome).encode())
        at_the_end = AtTheEnd()
    """)
    with RestLoopbackServer(200, QUOTE) as server:
        result = run_child(script, server.url)
    assert_clean(result)
    assert result[1] == str(QUOTE)
