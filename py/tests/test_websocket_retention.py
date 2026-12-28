"""A connection opened with the blocking ``connect()`` outlasts the last
reference to its client, as in 2.x, until it ends; the client is then freed
(#416).

Each script runs in a child process against a loopback server in this one. An
``atexit`` handler reports ``freed`` once the program ends with no product
client and no keepalive thread left.
"""
import os
import signal
import sys
import textwrap
import time

import pytest

from tests.test_websocket_keepalive import SUBSCRIPTIONS, Child, assert_clean_exit
from tests.ws_loopback import InProcessLoopbackServer

pytestmark = pytest.mark.timeout(60, method="thread")

PRELUDE = textwrap.dedent("""
    import asyncio, atexit, gc, os, sys, threading, warnings
    from fugle_marketdata import MarketDataError, ReconnectConfig, WebSocketClient

    url, product, mode, reconnect = sys.argv[1:5]
    subscription = %r[product]
    reconnect = {
        "off": ReconnectConfig.disabled(),
        "once": ReconnectConfig(max_attempts=1, initial_delay_ms=100, max_delay_ms=100),
    }[reconnect]
    reported = set()

    def say(line):
        print(line, flush=True)

    def once(line):
        if line not in reported:
            reported.add(line)
            say(line)

    def live():
        gc.collect()
        return sum(type(o).__name__.endswith("WebSocketClient") for o in gc.get_objects())

    def keepalives():
        return [t for t in threading.enumerate() if t.name.endswith("-keepalive")]

    def report():
        if live() == 0 and not keepalives():
            say("freed")
        else:
            say("leaked %%d %%d" %% (live(), len(keepalives())))

    atexit.register(report)

    def on_message(msg):
        if msg.get("event") == "data":
            once("data")

    def on_disconnect(*args):
        once("disconnect")

    def make(**kwargs):
        return WebSocketClient(api_key="test-key", base_url=url, reconnect=reconnect, **kwargs)

    def watch(ws):
        ws.on("message", on_message)
        ws.on("disconnect", on_disconnect)
        return ws
""" % (SUBSCRIPTIONS,))


def script(body):
    return PRELUDE + textwrap.dedent(body)


# What the program still refers to once `run()` has returned: nothing, the
# product client alone, or the outer client alone.
DROPPED = script("""
    def run():
        client = make()
        ws = watch(getattr(client, product))
        ws.connect()
        ws.subscribe(subscription)
        return {"nothing": None, "product": ws, "outer": client}[mode]

    kept = run()
    gc.collect()
    say("main-done")
    # References go with the module, ahead of `report`.
    atexit.register(lambda: globals().pop("kept"))
""")


@pytest.mark.parametrize("product", ["stock", "futopt"])
@pytest.mark.parametrize("kept", ["nothing", "product", "outer"])
@pytest.mark.parametrize("end", ["server-close", "reconnect-given-up"])
def test_lasts_until_the_connection_ends(product, kept, end):
    reconnect = "off" if end == "server-close" else "once"
    with InProcessLoopbackServer(flood=True) as srv:
        child = Child(srv.url, product, kept, reconnect, script=DROPPED)
        try:
            child.wait_line("main-done")
            child.wait_line("data")
            time.sleep(0.3)
            assert child.proc.poll() is None, child.stderr()
            assert srv.open_connections == 1
            if end == "server-close":
                srv.close_connections(1000, "bye")
            else:
                srv.refuse_connections()
                srv.drop_connections()
            assert_clean_exit(child)
            assert "disconnect" in child.lines
            # The outer client keeps its product clients, so it is let go by
            # then; see the script.
            assert child.lines[-1] == "freed", child.lines
        finally:
            child.kill()


# Nothing reads: no callback takes the messages and no iterator was made. A
# full buffer holds the stream reader, which still has to reach the end.
UNREAD = script("""
    def run():
        ws = make(message_buffer=2).stock
        if mode == "disconnect-callback":
            ws.on("disconnect", on_disconnect)
        ws.connect()
        ws.subscribe(subscription)
        if mode == "dropped-iterator":
            ws.messages()

    run()
    gc.collect()
    say("main-done")
""")


@pytest.mark.parametrize("mode", ["no-callbacks", "disconnect-callback", "dropped-iterator"])
@pytest.mark.parametrize("end", ["server-close", "reconnect-given-up"])
def test_ends_when_nothing_reads_the_messages(mode, end):
    reconnect = "off" if end == "server-close" else "once"
    with InProcessLoopbackServer(flood=True) as srv:
        child = Child(srv.url, mode=mode, reconnect=reconnect, script=UNREAD)
        try:
            child.wait_line("main-done")
            time.sleep(0.5)  # let both buffers fill
            assert child.proc.poll() is None, child.stderr()
            if end == "server-close":
                srv.close_connections(1000, "bye")
            else:
                srv.refuse_connections()
                srv.drop_connections()
            assert_clean_exit(child)
            assert ("disconnect" in child.lines) == (mode == "disconnect-callback")
            assert child.lines[-1] == "freed", child.lines
        finally:
            child.kill()


# An iterator that outlives the client goes on, and gets what was held for it
# after the connection ended.
ITERATOR = script("""
    def run():
        ws = make(message_buffer=2).stock
        ws.connect()
        ws.subscribe(subscription)
        return ws.messages()

    def consume(messages):
        for message in messages:
            once(message["event"])
        say("iteration-ended")

    reader = threading.Thread(target=consume, args=(run(),))
    gc.collect()
    reader.start()
""")


def test_an_iterator_lasts_as_long_as_the_connection():
    with InProcessLoopbackServer(flood=True) as srv:
        child = Child(srv.url, reconnect="off", script=ITERATOR)
        try:
            child.wait_line("data")
            time.sleep(0.3)
            assert child.proc.poll() is None, child.stderr()
            srv.close_connections(1000, "bye")
            child.wait_line("iteration-ended")
            assert_clean_exit(child)
            assert child.lines[-1] == "freed", child.lines
        finally:
            child.kill()


REPEATED = script("""
    def run():
        ws = make().stock
        ws.on("disconnect", on_disconnect)
        for _ in range(5):
            ws.connect()
            try:
                ws.connect()
            except MarketDataError as e:
                assert e.args[1] == 2011, e
            else:
                raise AssertionError("second connect() was accepted")
            assert len(keepalives()) <= 2, keepalives()
            ws.disconnect()
        # One connection that the server ends, then another.
        done = threading.Event()
        ws.on("disconnect", lambda *a: done.set())
        ws.connect()
        say("first")
        assert done.wait(10)
        ws.connect()
        say("second")

    run()
""")


def test_repeated_connects_leave_nothing_behind():
    with InProcessLoopbackServer() as srv:
        child = Child(srv.url, reconnect="off", script=REPEATED)
        try:
            child.wait_line("first")
            srv.close_connections(1000, "bye")
            child.wait_line("second")
            time.sleep(0.3)
            assert child.proc.poll() is None, child.stderr()
            assert srv.open_connections == 1
            srv.close_connections(1000, "bye")
            assert_clean_exit(child)
            assert child.lines[-1] == "freed", child.lines
        finally:
            child.kill()


DISCONNECT_FROM_CALLBACK = script("""
    def run():
        ws = make().stock

        def stop(msg):
            if msg.get("event") == "data":
                ws.disconnect()

        ws.on("message", stop)
        ws.connect()
        ws.subscribe(subscription)

    run()
""")


def test_disconnect_from_a_callback_frees_the_client():
    with InProcessLoopbackServer(flood=True) as srv:
        child = Child(srv.url, script=DISCONNECT_FROM_CALLBACK, reconnect="off")
        try:
            assert_clean_exit(child)
            # The closure over `ws` is a cycle, collected once disconnected.
            assert child.lines[-1] == "freed", child.lines
        finally:
            child.kill()


RAISES = script("""
    def run():
        ws = watch(make().stock)
        ws.connect()
        ws.subscribe(subscription)
        raise RuntimeError("uncaught")

    run()
""")


def test_an_uncaught_exception_does_not_close_the_connection():
    with InProcessLoopbackServer(flood=True) as srv:
        child = Child(srv.url, reconnect="off", script=RAISES, end_on_error=False)
        try:
            child.wait_line("data")
            time.sleep(0.5)
            assert child.proc.poll() is None, child.stderr()
            srv.close_connections(1000, "bye")
            child.wait_exit()
            assert child.proc.returncode == 1
            assert "uncaught" in child.stderr()
        finally:
            child.kill()


@pytest.mark.skipif(sys.platform == "win32", reason="SIGINT stands for Ctrl+C on POSIX only")
def test_ctrl_c_ends_the_wait_for_a_dropped_client():
    with InProcessLoopbackServer(flood=True) as srv:
        child = Child(srv.url, mode="nothing", reconnect="off", script=DROPPED)
        try:
            child.wait_line("data")
            time.sleep(0.3)
            child.proc.send_signal(signal.SIGINT)
            assert child.wait_exit() == 0, child.stderr()
            assert "Fatal Python error" not in child.stderr(), child.stderr()
        finally:
            child.kill()


# The forked child has neither the connection's threads nor its keepalive; it
# must still be able to end.
FORK = script("""
    import signal
    warnings.simplefilter("ignore", DeprecationWarning)
    atexit.unregister(report)

    def run():
        ws = watch(make().stock)
        ws.connect()
        ws.subscribe(subscription)
        return ws if mode == "referenced" else None

    kept = run()
    pid = os.fork()
    if not pid:
        signal.alarm(10)
        gc.collect()
        sys.exit(0)
    say("child %d" % os.waitpid(pid, 0)[1])
""")


@pytest.mark.skipif(not hasattr(os, "fork"), reason="no os.fork")
@pytest.mark.parametrize("mode", ["nothing", "referenced"])
def test_a_forked_child_can_exit(mode):
    with InProcessLoopbackServer(flood=True) as srv:
        child = Child(srv.url, mode=mode, reconnect="off", script=FORK)
        try:
            child.wait_line("child 0")
            child.wait_line("data")
            assert child.proc.poll() is None, child.stderr()
            srv.close_connections(1000, "bye")
            assert_clean_exit(child)
        finally:
            child.kill()


# The call that opened the connection decides whether dropping the client
# closes it.
MIXED = script("""
    warnings.simplefilter("always")
    caught = []
    warnings.showwarning = lambda message, *a, **k: caught.append(str(message))

    def unclosed():
        return sum("unclosed WebSocket" in message for message in caught)

    async def open_client():
        ws = make().stock
        ws.on("disconnect", on_disconnect)
        if mode == "async-then-sync":
            await ws.connect_async()
            await ws.disconnect_async()
            ws.connect()
        elif mode == "sync-then-async":
            ws.connect()
            ws.disconnect()
            await ws.connect_async()
        elif mode == "refused-sync-after-async":
            await ws.connect_async()
            try:
                ws.connect()
            except MarketDataError:
                say("refused")
        elif mode == "refused-async-after-sync":
            ws.connect()
            try:
                await ws.connect_async()
            except MarketDataError:
                say("refused")

    asyncio.run(open_client())
    gc.collect()
    say("dropped")
    threading.Event().wait(0.5)
    say("warned %d" % unclosed())
""")


@pytest.mark.parametrize("mode, retained", [
    ("async-then-sync", True),
    ("sync-then-async", False),
    ("refused-sync-after-async", False),
    ("refused-async-after-sync", True),
])
def test_the_opening_call_decides(mode, retained):
    with InProcessLoopbackServer() as srv:
        child = Child(srv.url, mode=mode, reconnect="off", script=MIXED)
        try:
            child.wait_line("dropped")
            child.wait_line("warned %d" % (not retained))
            if retained:
                assert child.proc.poll() is None, child.stderr()
                assert srv.open_connections == 1
                srv.close_connections(1000, "bye")
            assert_clean_exit(child)
            assert srv.open_connections == 0
            assert child.lines[-1] == "freed", child.lines
        finally:
            child.kill()


# `connect()` waits for the `authenticated` callback on the calling thread,
# here both before the fork and in the child. It used to wait with a std
# channel, which on macOS parks on a semaphore the child does not inherit: the
# child crashed.
FORK_CONNECT = script("""
    import signal, time
    warnings.simplefilter("ignore", DeprecationWarning)
    atexit.unregister(report)

    def connect():
        ws = make().stock
        ws.on("authenticated", lambda frame: time.sleep(0.2))
        ws.connect()
        ws.disconnect()

    connect()
    pid = os.fork()
    if not pid:
        signal.alarm(10)
        connect()
        os._exit(0)
    say("child %d" % os.waitpid(pid, 0)[1])
""")


@pytest.mark.skipif(not hasattr(os, "fork"), reason="no os.fork")
def test_a_forked_child_can_connect():
    with InProcessLoopbackServer() as srv:
        child = Child(srv.url, reconnect="off", script=FORK_CONNECT)
        try:
            child.wait_line("child 0")
            assert_clean_exit(child)
        finally:
            child.kill()


# `disconnect()` itself lets go of the client, without waiting for the
# keepalive thread to wake.
FREED_AT_ONCE = script("""
    def run(how):
        ws = make().stock
        ws.connect()
        if how == "disconnect":
            ws.disconnect()
        else:
            async def close():
                await ws.disconnect_async()
            asyncio.run(close())

    for _ in range(100):
        for how in ("disconnect", "disconnect_async"):
            run(how)
            assert live() == 0, how
    say("done")
""")


def test_disconnect_frees_the_client_before_it_returns():
    with InProcessLoopbackServer() as srv:
        child = Child(srv.url, reconnect="off", script=FREED_AT_ONCE)
        try:
            child.wait_line("done")
            assert_clean_exit(child)
        finally:
            child.kill()
