"""The forking program behind ``test_websocket_fork.py`` (#424).

Run as ``ws_fork_child.py SCENARIO PRODUCT`` in a process of its own. The
loopback server runs on threads of the parent, so the forked child does not
have it, and the parent can watch and cut connections.

Prints ``ok`` and exits 0, or says what went wrong. A process of it that gets
SIGABRT prints the stacks of its threads first, and so does a forked child that
is killed for being stuck.
"""
import asyncio
import faulthandler
import gc
import multiprocessing
import os
import signal
import sys
import threading
import time
import warnings

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

# Before the fork, as a child may be stuck before it runs any code of its own.
faulthandler.enable()
faulthandler.register(signal.SIGALRM, chain=True)


def note_in_child(text):
    """Have each forked child say ``text`` when it has got this far."""
    os.register_at_fork(
        after_in_child=lambda: os.write(2, f"child {os.getpid()}: {text}\n".encode())
    )


# In the order of registration: the SDK registers its handler when imported.
note_in_child("forked, before the SDK's at-fork handler")
import fugle_marketdata  # noqa: E402, F401

note_in_child("after the SDK's at-fork handler")

from ws_loopback import SILENT_API_KEY, InProcessLoopbackServer  # noqa: E402

# A forked child that is stuck is killed after this long.
CHILD_TIMEOUT_S = 10
TIMEOUT_S = 5


def fork(body):
    """Run ``body`` in a forked child; its pid."""
    pid = os.fork()
    if pid:
        return pid
    status = 1
    try:
        signal.alarm(CHILD_TIMEOUT_S)
        body()
        status = 0
    except SystemExit:
        # ``sys.exit()`` of a scenario: the whole interpreter shutdown runs.
        signal.alarm(CHILD_TIMEOUT_S)
        raise
    except BaseException as e:  # noqa: BLE001 - reported, then exit
        os.write(2, f"child: {e!r}\n".encode())
    finally:
        if not isinstance(sys.exc_info()[1], SystemExit):
            os._exit(status)


def wait(pid):
    status = os.waitpid(pid, 0)[1]
    assert not status, f"the child failed: status {status}"


def until(condition, what):
    deadline = time.monotonic() + TIMEOUT_S
    while not condition():
        assert time.monotonic() < deadline, f"timed out waiting for {what}"
        time.sleep(0.01)


def raises(call, text):
    try:
        call()
    except Exception as e:  # noqa: BLE001 - checked
        assert text in str(e), f"{e!r} does not say {text!r}"
    else:
        raise AssertionError(f"did not raise {text!r}")


class Events:
    """The names of the events the callbacks got, in order.

    No lock of its own, unlike ``ws_loopback.Recorder``: a child forked while
    a callback held it would wait for it for good.
    """

    NAMES = ("connect", "authenticated", "disconnect", "reconnect", "error", "message")

    def __init__(self, client):
        self.names = []
        for name in self.NAMES:
            client.on(name, lambda *_, name=name: self.names.append(name))


class Parent:
    """A connected client of one product, and what its callbacks got."""

    def __init__(self, product, server, **kwargs):
        from fugle_marketdata import WebSocketClient

        self.server = server
        self.ws = WebSocketClient(api_key="test-key", base_url=server.url, **kwargs)
        self.client = getattr(self.ws, product)
        self.events = Events(self.client)

    def count(self, name):
        return self.events.names.count(name)

    def check(self):
        """The connection still works and nobody saw it end."""
        before = self.count("message")
        self.client.subscribe("trades", "2330")
        until(lambda: self.count("message") >= before + 2, "messages in the parent")
        assert self.client.is_connected()
        assert self.count("disconnect") == 0, self.events.names


def inherited_is_not_connected(client):
    """What a child sees of the parent's connection."""
    assert client.is_connected() is False
    assert client.is_closed() is False
    assert client.last_disconnect is None
    assert client.local_subscriptions() == []
    assert client.messages_dropped_total() == 0
    raises(client.ping, "Not connected")
    raises(lambda: client.subscribe("trades", "2330"), "Not connected")
    raises(lambda: client.unsubscribe("trades-2330"), "Not connected")
    raises(client.subscriptions, "Not connected")
    raises(client.messages, "Not connected")
    raises(client.measure_latency, "closed")


def child_calls(parent):
    """The child finds no connection, and closing it does nothing."""
    client = parent.client
    client.connect()
    client.subscribe("trades", "2330")
    until(lambda: parent.count("message") >= 2, "messages")
    iterator = client.messages()

    def child():
        inherited_is_not_connected(client)
        assert list(iterator) == [] and iterator.try_recv() is None
        client.disconnect()
        client.disconnect()
        inherited_is_not_connected(parent.client)

    wait(fork(child))
    parent.check()
    client.disconnect()
    assert list(iterator) == []
    assert parent.count("disconnect") == 1, parent.events.names


def exits(parent):
    """A child that lets go of the client, or just ends."""
    client = parent.client
    client.connect()

    def collect():
        parent.client = parent.ws = None
        nonlocal client
        client = None
        gc.collect()
        sys.exit(0)

    def interpreter_exit():
        sys.exit(0)

    def disconnect_then_exit():
        client.disconnect()
        sys.exit(0)

    for body in (collect, interpreter_exit, disconnect_then_exit, lambda: os._exit(0)):
        wait(fork(body))
        parent.check()
    process = multiprocessing.get_context("fork").Process(target=client.disconnect)
    process.start()
    process.join(CHILD_TIMEOUT_S)
    assert process.exitcode == 0, f"multiprocessing child: {process.exitcode}"
    parent.check()
    client.disconnect()
    assert parent.count("disconnect") == 1


def reconnects_in_child(parent):
    """The child opens its own connection with the inherited callbacks."""
    client = parent.client
    client.connect()
    accepted = parent.server.connections_accepted

    def child():
        parent.events.names.clear()
        parent.ws.stock.set_credentials(api_key="child-key")
        parent.ws.futopt.set_credentials(api_key="child-key")
        client.connect()
        assert client.is_connected()
        client.subscribe("trades", "2330")
        until(lambda: parent.count("message") >= 2, "messages in the child")
        client.disconnect()
        assert parent.count("disconnect") == 1, parent.events.names

        async def again():
            # The parent has not used any ``*_async`` method.
            await client.connect_async()
            assert client.is_connected()
            await client.disconnect_async()

        asyncio.run(again())
        client.connect()
        # Left for the interpreter's shutdown, after a disconnect.
        client.disconnect()
        sys.exit(0)

    pid = fork(child)
    wait(pid)
    assert parent.server.connections_accepted == accepted + 3
    assert parent.server.auth_data[-1] == {"apikey": "child-key"}
    parent.check()
    client.disconnect()


def async_parent(parent):
    """The parent connects with ``connect_async()``."""
    client = parent.client

    async def main():
        await client.connect_async()

        def quiet():
            inherited_is_not_connected(client)
            client.disconnect()

        def collect():
            nonlocal client
            parent.client = parent.ws = client = None
            gc.collect()

        def reconnect():
            client.connect()
            assert client.is_connected()
            client.disconnect()

        def awaited():
            # ``fork`` happened inside the parent's running loop.
            asyncio.events._set_running_loop(None)

            async def nothing_to_close():
                # The parent has used ``*_async``; these need none of it.
                await asyncio.wait_for(client.disconnect_async(), TIMEOUT_S)
                await asyncio.wait_for(client.__aexit__(None, None, None), TIMEOUT_S)

            asyncio.run(nothing_to_close())

        for body in (quiet, collect, reconnect, awaited, lambda: os._exit(0)):
            wait(fork(body))
            await asyncio.get_running_loop().run_in_executor(None, parent.check)
        await client.disconnect_async()
        assert parent.count("disconnect") == 1, parent.events.names

    asyncio.run(main())


def busy_parent(parent):
    """Forks while other threads use the client and a callback is running."""
    client = parent.client
    in_callback = threading.Event()

    def slow(_message):
        in_callback.set()
        time.sleep(0.005)

    client.on("message", slow)
    client.connect()
    stop = threading.Event()
    errors = []

    def use():
        try:
            while not stop.is_set():
                client.subscribe("trades", "2330")
                client.is_connected()
                parent.ws.stock.set_credentials(api_key="test-key")
                time.sleep(0.002)
        except BaseException as e:  # noqa: BLE001 - asserted below
            errors.append(e)

    threads = [threading.Thread(target=use) for _ in range(3)]
    for thread in threads:
        thread.start()
    try:
        assert in_callback.wait(TIMEOUT_S)
        for i in range(12):

            def child():
                assert not client.is_connected()
                client.on("error", print)
                client.off("error")
                client.disconnect()
                if i % 3 == 0:
                    client.off("message", slow)
                    client.connect()
                    client.ping()
                    client.disconnect()
                sys.exit(0)

            started = time.monotonic()
            wait(fork(child))
            # The callbacks running in the parent do not hold up its exit.
            took = time.monotonic() - started
            assert i % 3 == 0 or took < 0.9, f"the child took {took:.2f}s to exit"
    finally:
        stop.set()
        for thread in threads:
            thread.join()
    assert not errors, errors[0]
    client.off("message", slow)
    parent.check()
    client.disconnect()
    assert parent.count("disconnect") == 1


def connecting_parent(parent):
    """Forks while another thread is in the handshake."""
    client = parent.client
    outcome = []

    def connect():
        try:
            client.connect()
        except BaseException as e:  # noqa: BLE001 - asserted below
            outcome.append(e)

    thread = threading.Thread(target=connect)
    thread.start()
    until(lambda: parent.server.auth_data, "the handshake")

    def child():
        assert not client.is_connected()
        client.disconnect()
        sys.exit(0)

    wait(fork(child))
    time.sleep(0.2)
    assert thread.is_alive() and not outcome, outcome
    client.disconnect()
    thread.join(TIMEOUT_S)
    assert not thread.is_alive() and "2010" in str(outcome[0].args), outcome


def reconnecting_parent(parent):
    """Forks while the parent is reconnecting."""
    client = parent.client
    client.connect()
    client.subscribe("trades", "2330")
    until(lambda: parent.count("message") >= 2, "messages")
    parent.server.refuse_connections()
    parent.server.drop_connections()
    until(lambda: parent.count("reconnect") >= 1, "a reconnect attempt")

    def child():
        assert not client.is_connected()
        raises(client.ping, "Not connected")
        client.disconnect()
        sys.exit(0)

    wait(fork(child))
    authenticated = parent.count("authenticated")
    messages = parent.count("message")
    parent.server.refuse_connections(False)
    until(lambda: parent.count("authenticated") > authenticated, "the reconnect")
    until(lambda: parent.count("message") > messages, "resubscribed messages")
    assert client.is_connected()
    disconnects = parent.count("disconnect")
    client.disconnect()
    assert parent.count("disconnect") == disconnects + 1


def stuck_at_fork(_parent):
    """For the test of the report: a child stuck before it runs our code."""
    os.register_at_fork(after_in_child=threading.Event().wait)
    wait(fork(lambda: None))


def stuck_in_child(_parent):
    """For the test of the report: a child that its alarm kills."""

    def child():
        signal.alarm(1)
        threading.Event().wait()

    wait(fork(child))


SCENARIOS = {
    f.__name__: f
    for f in (
        child_calls,
        exits,
        reconnects_in_child,
        async_parent,
        busy_parent,
        connecting_parent,
        reconnecting_parent,
        stuck_at_fork,
        stuck_in_child,
    )
}


def main(scenario, product):
    # Python 3.12+ warns about forking a process that has threads.
    warnings.simplefilter("ignore", DeprecationWarning)
    from fugle_marketdata import ReconnectConfig

    kwargs = {}
    if scenario == "reconnecting_parent":
        kwargs["reconnect"] = ReconnectConfig(initial_delay_ms=100, max_delay_ms=200)
    server = InProcessLoopbackServer().__enter__()
    parent = Parent(product, server, **kwargs)
    if scenario == "connecting_parent":
        from fugle_marketdata import WebSocketClient

        parent.ws = WebSocketClient(api_key=SILENT_API_KEY, base_url=server.url)
        parent.client = getattr(parent.ws, product)
    SCENARIOS[scenario](parent)
    print("ok", flush=True)


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
