"""A cancelled ``disconnect_async()`` still closes; a client may be freed on
any thread; a connection that is over for good keeps no thread or file
descriptor.

Each script runs in a child process against a loopback server in this one.
"""
import asyncio
import os
import textwrap
import time

import pytest

from fugle_marketdata import MarketDataError, ReconnectConfig, WebSocketClient
from tests.test_websocket_keepalive import SUBSCRIPTIONS, Child, assert_clean_exit
from tests.ws_loopback import InProcessLoopbackServer

pytestmark = pytest.mark.timeout(120, method="thread")

PRELUDE = textwrap.dedent("""
    import asyncio, gc, os, subprocess, sys, threading, time
    from fugle_marketdata import MarketDataError, ReconnectConfig, WebSocketClient

    url, product, mode, reconnect = sys.argv[1:5]
    subscription = %r[product]
    reconnect = {
        "off": ReconnectConfig.disabled(),
        "once": ReconnectConfig(max_attempts=1, initial_delay_ms=100, max_delay_ms=100),
    }[reconnect]
    problems = []
    sys.unraisablehook = lambda u: problems.append(repr(u.exc_value))
    threading.excepthook = lambda a: problems.append(repr(a.exc_value))

    def say(line):
        print(line, flush=True)

    def make(**kwargs):
        client = WebSocketClient(api_key="test-key", base_url=url, reconnect=reconnect, **kwargs)
        return getattr(client, product)

    def live():
        gc.collect()
        return sum(type(o).__name__.endswith("WebSocketClient") for o in gc.get_objects())

    def keepalives():
        return [t for t in threading.enumerate() if t.name.endswith("-keepalive")]

    def wait(condition, what):
        deadline = time.monotonic() + 10
        while not condition():
            if time.monotonic() > deadline:
                raise SystemExit("timed out waiting for " + what)
            time.sleep(0.01)
""" % (SUBSCRIPTIONS,))


def script(body):
    return PRELUDE + textwrap.dedent(body)


def wait_until(condition, timeout=10):
    deadline = time.monotonic() + timeout
    while not condition():
        assert time.monotonic() < deadline
        time.sleep(0.01)


CANCELLED = script("""
    async def cancelled(ws):
        try:
            await asyncio.wait_for(ws.disconnect_async(), float(os.environ["CANCEL_AFTER"]))
        except asyncio.TimeoutError:
            say("cancelled")

    async def again(ws):
        await cancelled(ws)
        await ws.disconnect_async()

    def run():
        ws = make()
        ws.on("disconnect", lambda *a: say("disconnect"))
        ws.connect()
        say("connected")
        sys.stdin = None
        time.sleep(0.3)
        if mode == "await-again":
            asyncio.run(again(ws))
        else:
            # The loop closes as soon as the wait is given up.
            asyncio.run(cancelled(ws))
        if mode == "disconnect":
            ws.disconnect()
        if mode != "leave":
            say("returned")
            # The thread may still be ending when the disconnect returns.
            wait(lambda: not keepalives(), "the keepalive thread to end")
            say("no keepalive")

    run()
    say("problems %r" % problems)
""")


@pytest.mark.parametrize("product", ["stock", "futopt"])
@pytest.mark.parametrize("after", [0.1, 0.5, 1])
@pytest.mark.parametrize("then", ["leave", "disconnect", "await-again"])
def test_cancelled_disconnect_async_still_closes(monkeypatch, product, after, then):
    monkeypatch.setenv("CANCEL_AFTER", str(after))
    with InProcessLoopbackServer() as srv:
        srv.hold_next_close()
        child = Child(srv.url, product, then, "off", script=CANCELLED)
        try:
            child.wait_line("connected")
            child.wait_line("cancelled")
            child.proc.wait(20)
            assert_clean_exit(child)
            assert "disconnect" in child.lines, child.lines
            assert "problems []" in child.lines, child.lines
            if then != "leave":
                # It returned only once the close was over.
                assert child.lines.index("disconnect") < child.lines.index("returned"), child.lines
                assert "no keepalive" in child.lines, child.lines
            srv.release_close()
            wait_until(lambda: srv.open_connections == 0)
        finally:
            srv.release_close()
            child.kill()


@pytest.mark.parametrize("product", ["stock", "futopt"])
def test_failed_connect_does_not_cut_a_close_short(product):
    """The close runs on the runtime ``connect()`` made, which a later connect
    that fails must leave alone."""
    with InProcessLoopbackServer() as srv:
        client = WebSocketClient(
            api_key="test-key", base_url=srv.url, reconnect=ReconnectConfig.disabled()
        )
        ws = getattr(client, product)
        ws.connect()
        srv.hold_next_close()

        async def main():
            closing = asyncio.ensure_future(ws.disconnect_async())
            try:
                assert await asyncio.get_running_loop().run_in_executor(
                    None, srv.wait_close_held, 10
                )
                srv.refuse_connections()
                with pytest.raises(MarketDataError):
                    await ws.connect_async()
                await asyncio.sleep(0.5)
                assert not closing.done()
            finally:
                srv.release_close()
                await closing

        asyncio.run(main())


FREED_ON_A_RUNTIME_THREAD = script("""
    def close():
        ws = make()
        ws.connect()
        return ws.disconnect_async()

    async def main():
        for _ in range(300):
            await close()

    asyncio.run(main())
    wait(lambda: not keepalives() and live() == 0, "the clients to be freed")
    say("problems %r" % problems)
""")


@pytest.mark.parametrize("product", ["stock", "futopt"])
def test_client_may_be_freed_on_a_runtime_thread(product):
    with InProcessLoopbackServer() as srv:
        child = Child(srv.url, product, "-", "off", script=FREED_ON_A_RUNTIME_THREAD)
        try:
            child.proc.wait(90)
            assert_clean_exit(child)
            assert child.lines == ["problems []"], child.lines
            assert "panicked" not in child.stderr(), child.stderr()
        finally:
            child.kill()


# The server end of each connection is driven from the child, so that 100 of
# them need no exchange with this process: the server is a thread of the child.
ENDED = textwrap.dedent("""
    from tests.ws_loopback import InProcessLoopbackServer

    def threads():
        if os.path.isdir("/proc/self/task"):
            return len(os.listdir("/proc/self/task"))
        out = subprocess.run(["ps", "-M", str(os.getpid())], capture_output=True, text=True)
        return len(out.stdout.splitlines()) - 1

    def fds():
        return len(os.listdir("/proc/self/fd" if os.path.isdir("/proc/self/fd") else "/dev/fd"))

    def thread_names():
        if not os.path.isdir("/proc/self/task"):
            return threads()
        names = {}
        for task in os.listdir("/proc/self/task"):
            try:
                with open("/proc/self/task/%s/comm" % task) as comm:
                    name = comm.read().strip()
            except OSError:
                continue  # it has just ended
            names[name] = names.get(name, 0) + 1
        return names

    kept = []
    delivered = [0]

    def deliver(msg, ws):
        delivered[0] += 1

    def cycle(srv):
        # Small, so that the flood fills it and an idle iterator holds the reader.
        ws = make(message_buffer=8) if mode == "idle-iterator" else make()
        ended = threading.Event()
        ws.on("disconnect", lambda *a: ended.set() if mode != "given-up" else None)
        ws.on("error", lambda *a: None)
        if mode == "given-up":
            ws.on("disconnect", lambda *a: None)
            ws.on("reconnect", lambda *a: None)
        # The callbacks refer to the client. With a `message` callback nothing
        # is handed to an iterator.
        if mode != "idle-iterator":
            ws.on("message", lambda msg, ws=ws: deliver(msg, ws))
        if mode == "rejected":
            srv.reject_auth()
        if mode == "refused":
            srv.refuse_connections()
        if mode.startswith("async"):
            async def run():
                await ws.connect_async()
                srv.close_connections(1000, "bye")
                while not ended.is_set():
                    await asyncio.sleep(0.005)
            asyncio.run(run())
        elif mode in ("rejected", "refused"):
            try:
                ws.connect()
            except MarketDataError:
                pass
            else:
                raise SystemExit("connected")
        else:
            ws.connect()
            if mode == "given-up":
                srv.refuse_connections()
                srv.drop_connections()
                wait(lambda: ws.is_closed(), "the end")
                srv.refuse_connections(False)
            else:
                if mode in ("idle-iterator", "flood"):
                    ws.subscribe(subscription)
                    if mode == "idle-iterator":
                        kept.append(ws.messages())
                    time.sleep(0.05)
                srv.close_connections(1000, "bye")
                # A flood is left to finish later, so that many overlap.
                if mode not in ("idle-iterator", "flood"):
                    assert ended.wait(10)
        # Kept, so that nothing is owed to the garbage collector.
        if not mode.endswith("collected"):
            kept.append(ws)

    with InProcessLoopbackServer(flood=mode in ("idle-iterator", "flood")) as srv:
        url = srv.url
        for _ in range(5):
            cycle(srv)
        time.sleep(0.5)
        base = threads(), fds()
        rounds = 100
        for _ in range(rounds):
            cycle(srv)

        def flat():
            gc.collect()
            # A reader held by an idle iterator stays, and so does its
            # keepalive; the client's runtime is what goes.
            allowed = 2 * rounds if mode == "idle-iterator" else 0
            return threads() <= base[0] + allowed + 4 and fds() <= base[1] + 4

        deadline = time.monotonic() + 10
        while not flat() and time.monotonic() < deadline:
            time.sleep(0.1)
        if mode == "idle-iterator" and threads() < base[0] + rounds:
            say("the iterators held no reader: %r -> %r" % (base, (threads(), fds())))
        elif flat():
            say("flat")
        else:
            # With a `message` callback: some still being delivered means slow,
            # none means stuck.
            before = delivered[0]
            time.sleep(1)
            say("grew %r -> %r, %d messages in the last second, threads %r"
                % (base, (threads(), fds()), delivered[0] - before, thread_names()))
        if mode.endswith("collected"):
            say("live %d" % live())
        say("problems %r" % problems)
    os._exit(0)
""")


@pytest.mark.skipif(os.name == "nt", reason="counts threads and file descriptors")
@pytest.mark.parametrize(
    "end",
    [
        "server-close",
        "server-close-collected",
        "given-up",
        "rejected",
        "refused",
        "async",
        "async-collected",
        "idle-iterator",
        "flood",
    ],
)
def test_an_ended_connection_keeps_no_thread_or_descriptor(end):
    reconnect = "once" if end == "given-up" else "off"
    env_product = "stock"
    child = Child("-", env_product, end, reconnect, script=PRELUDE + ENDED)
    try:
        child.proc.wait(100)
        assert_clean_exit(child)
        assert "flat" in child.lines, child.lines
        assert "problems []" in child.lines, child.lines
        if end.endswith("collected"):
            (count,) = [int(line.split()[1]) for line in child.lines if line.startswith("live ")]
            assert count <= 2, child.lines
    finally:
        child.kill()


AFTER_THE_END = script("""
    ws = make(message_buffer=64)
    calls = []

    def on_disconnect(*args):
        calls.append("disconnect")
        if mode == "reconnect-in-callback" and len(calls) == 1:
            ws.connect()
            ws.subscribe(subscription)
            calls.append("reconnected")

    ws.on("disconnect", on_disconnect)
    ws.connect()
    ws.subscribe(subscription)
    say("connected")
    if mode == "reconnect-in-callback":
        wait(lambda: "reconnected" in calls, "the second connection")
        time.sleep(0.3)
        assert ws.is_connected() and not ws.is_closed()
        ws.ping()
        ws.disconnect()
        say("ok")
    else:
        wait(lambda: calls, "the end")
        time.sleep(0.3)
        assert ws.is_closed() and not ws.is_connected()
        assert ws.last_disconnect is not None
        for call in (lambda: ws.subscribe(subscription), ws.ping, ws.measure_latency):
            try:
                call()
            except MarketDataError as e:
                say("raised " + type(e).__name__)
        # What was queued is read, and the iteration ends.
        say("read %s" % (sum(1 for _ in ws.messages()) > 0))
        ws.connect()
        ws.ping()
        assert ws.is_connected()
        ws.disconnect()
        say("ok")
    say("problems %r" % problems)
""")


@pytest.mark.parametrize("product", ["stock", "futopt"])
@pytest.mark.parametrize("mode", ["read-after", "reconnect-in-callback"])
def test_client_is_usable_after_the_connection_ends(product, mode):
    with InProcessLoopbackServer(flood=True) as srv:
        child = Child(srv.url, product, mode, "off", script=AFTER_THE_END)
        try:
            child.wait_line("connected")
            time.sleep(0.3)
            srv.close_connections(1000, "bye")
            assert_clean_exit(child)
            assert "ok" in child.lines, child.lines
            assert "problems []" in child.lines, child.lines
            if mode == "read-after":
                raised = [line for line in child.lines if line.startswith("raised ")]
                assert len(raised) == 3, child.lines
                assert "read True" in child.lines, child.lines
        finally:
            child.kill()
