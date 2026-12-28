"""``disconnect()`` during the part of a ``connect()`` that has nothing to close
yet: before it is let in, and before its connection can be aborted (#568).

The connect ends with 2010, as in C# and Go, and leaves no connection.
It used to go on and connect. The moments are reached by holding the connect
there, not by timing.
"""
import asyncio
import threading
import time

import pytest

from fugle_marketdata import AuthError, MarketDataError
from tests.ws_loopback import (
    PANIC_ENV,
    InProcessLoopbackServer,
    Recorder,
    disconnect_quietly,
    is_debug_build,
    product_ws,
    to_thread,
)

PRODUCTS = [pytest.param("stock", id="stock"), pytest.param("futopt", id="futopt")]
TIMEOUT_S = 10

pytestmark = pytest.mark.timeout(120, method="thread")


@pytest.fixture
def server():
    with InProcessLoopbackServer() as srv:
        yield srv


class Hold:
    """Holds the first ``connect()`` at one place until ``release()``."""

    def __init__(self, directory):
        self._directory = directory

    def wait_reached(self):
        deadline = time.monotonic() + TIMEOUT_S
        while not (self._directory / "reached").exists():
            assert time.monotonic() < deadline, "connect() did not get there"
            time.sleep(0.005)

    def release(self):
        (self._directory / "go").touch()


@pytest.fixture
def hold_at(tmp_path, monkeypatch):
    if not is_debug_build():
        pytest.skip("release build: nothing holds a connect()")

    def at(site):
        monkeypatch.setenv(PANIC_ENV, f"{site}:{tmp_path}")
        return Hold(tmp_path)

    yield at
    (tmp_path / "go").touch()


def start_connect(ws):
    """``ws.connect()`` on a thread; the list gets its error, or ``None``."""
    outcome = []

    def connect():
        try:
            ws.connect()
            outcome.append(None)
        except Exception as e:  # noqa: BLE001 - asserted by the caller
            outcome.append(e)

    thread = threading.Thread(target=connect, daemon=True)
    thread.start()
    return thread, outcome


def assert_aborted(error):
    assert isinstance(error, MarketDataError), f"connect() was not aborted: {error!r}"
    assert error.args[1] == 2010, error
    assert "Connection aborted" in str(error)


@pytest.mark.parametrize("product", PRODUCTS)
@pytest.mark.parametrize("site", ["ws_hold_run", "ws_hold_open"])
def test_disconnect_before_the_connection_can_be_aborted(server, hold_at, site, product):
    hold = hold_at(site)
    ws = product_ws(server.url, product)
    rec = Recorder(ws)
    thread, outcome = start_connect(ws)
    try:
        hold.wait_reached()
        ws.disconnect()
        if site == "ws_hold_open":
            assert ws.is_closed() is True
        hold.release()
        thread.join(TIMEOUT_S)
        assert not thread.is_alive()
        assert_aborted(outcome[0])
        # Fired by the time `connect()` raised, though `disconnect()` had no
        # callback to wait for yet. Not let in yet, it had nothing to close.
        assert rec.names() == (["disconnect"] if site == "ws_hold_open" else [])
        assert ws.is_connected() is False
        assert ws.is_closed() is True
        assert server._server.connections_accepted == 0
    finally:
        hold.release()
        thread.join(TIMEOUT_S)
        disconnect_quietly(ws)


@pytest.mark.parametrize("product", PRODUCTS)
@pytest.mark.parametrize("site", ["ws_hold_run", "ws_hold_open"])
def test_disconnect_async_before_the_connection_can_be_aborted(server, hold_at, site, product):
    hold = hold_at(site)
    ws = product_ws(server.url, product)
    rec = Recorder(ws)

    async def scenario():
        connect = asyncio.ensure_future(ws.connect_async())
        await to_thread(hold.wait_reached)
        await ws.disconnect_async()
        hold.release()
        try:
            await asyncio.wait_for(connect, TIMEOUT_S)
        except MarketDataError as e:
            return e

    try:
        assert_aborted(asyncio.run(scenario()))
        assert rec.names() == (["disconnect"] if site == "ws_hold_open" else [])
        assert ws.is_connected() is False
        assert ws.is_closed() is True
        assert server._server.connections_accepted == 0
    finally:
        hold.release()
        disconnect_quietly(ws)


@pytest.mark.parametrize("product", PRODUCTS)
def test_closed_after_ending_a_connect_that_follows_a_failed_one(server, hold_at, product):
    ws = product_ws(server.url, product)
    server.reject_auth()
    with pytest.raises(AuthError):
        ws.connect()
    assert ws.is_closed() is False

    hold = hold_at("ws_hold_run")
    thread, outcome = start_connect(ws)
    try:
        hold.wait_reached()
        ws.disconnect()
        hold.release()
        thread.join(TIMEOUT_S)
        assert not thread.is_alive()
        assert_aborted(outcome[0])
        assert ws.is_closed() is True
    finally:
        hold.release()
        thread.join(TIMEOUT_S)
        disconnect_quietly(ws)


@pytest.mark.parametrize("product", PRODUCTS)
def test_connect_right_after_leaves_the_new_connection_alone(server, hold_at, product):
    hold = hold_at("ws_hold_open")
    ws = product_ws(server.url, product)
    thread, outcome = start_connect(ws)
    try:
        hold.wait_reached()
        ws.disconnect()
        # The aborted one has yet to notice.
        ws.connect()
        assert ws.is_closed() is False
        assert ws.is_connected() is True

        hold.release()
        thread.join(TIMEOUT_S)
        assert not thread.is_alive()
        assert_aborted(outcome[0])
        assert ws.is_closed() is False
        assert ws.is_connected() is True
        # On a runtime of its own, still there.
        assert ws.measure_latency(timeout_ms=5000) > 0
        assert server._server.connections_accepted == 1
    finally:
        hold.release()
        thread.join(TIMEOUT_S)
        disconnect_quietly(ws)


@pytest.mark.parametrize("product", PRODUCTS)
def test_connect_async_right_after_leaves_the_new_connection_alone(server, hold_at, product):
    hold = hold_at("ws_hold_open")
    ws = product_ws(server.url, product)

    async def scenario():
        first = asyncio.ensure_future(ws.connect_async())
        await to_thread(hold.wait_reached)
        await ws.disconnect_async()
        await ws.connect_async()
        assert ws.is_closed() is False
        hold.release()
        with pytest.raises(MarketDataError) as aborted:
            await asyncio.wait_for(first, TIMEOUT_S)
        assert_aborted(aborted.value)
        assert ws.is_closed() is False
        assert ws.is_connected() is True
        assert await ws.measure_latency_async(timeout_ms=5000) > 0
        await ws.disconnect_async()

    try:
        asyncio.run(scenario())
    finally:
        hold.release()
        disconnect_quietly(ws)


@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_async_leaves_a_connect_run_after_it_alone(server, product):
    ws = product_ws(server.url, product)

    async def scenario():
        for _ in range(20):
            await asyncio.gather(ws.disconnect_async(), ws.connect_async())
            assert ws.is_connected() is True

    try:
        asyncio.run(scenario())
    finally:
        disconnect_quietly(ws)


@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_waits_for_the_callback_of_a_cancelled_connect(server, hold_at, product):
    """Aborted before its connection could be, then cancelled while it waits
    for its ``disconnect`` callback."""
    hold = hold_at("ws_hold_open")
    ws = product_ws(server.url, product)
    running, let_go, finished = threading.Event(), threading.Event(), threading.Event()

    def callback(*_):
        running.set()
        let_go.wait(TIMEOUT_S)
        finished.set()

    ws.on("disconnect", callback)

    async def scenario():
        connect = asyncio.ensure_future(ws.connect_async())
        await to_thread(hold.wait_reached)
        await ws.disconnect_async()
        hold.release()
        assert await to_thread(running.wait, TIMEOUT_S)
        connect.cancel()
        with pytest.raises(asyncio.CancelledError):
            await connect
        # The connect's own task may take a moment to be dropped.
        await asyncio.sleep(0.2)
        closing = asyncio.ensure_future(ws.disconnect_async())
        done, _ = await asyncio.wait([closing], timeout=0.3)
        assert not done, "did not wait for the callback"
        let_go.set()
        await asyncio.wait_for(closing, TIMEOUT_S)
        assert finished.is_set()

    try:
        asyncio.run(scenario())
    finally:
        let_go.set()
        hold.release()
        disconnect_quietly(ws)


@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_waits_for_the_callbacks_of_a_superseded_connect(server, hold_at, product):
    """A connect fails and waits for its callbacks; a `disconnect()` lets the
    next one in, which takes its place. The next `disconnect()` still waits
    for those callbacks."""
    hold = hold_at("ws_hold_failed")
    server.reject_auth()
    ws = product_ws(server.url, product)
    running, let_go, finished = threading.Event(), threading.Event(), threading.Event()

    def callback(*_):
        running.set()
        let_go.wait(TIMEOUT_S)
        finished.set()

    ws.on("unauthenticated", callback)
    thread, outcome = start_connect(ws)
    try:
        assert running.wait(TIMEOUT_S)
        # Until then a `disconnect()` aborts it, and waits for the callback.
        hold.wait_reached()
        hold.release()
        server.reject_auth(False)
        ws.disconnect()
        ws.connect()
        # Superseded: it raises without waiting any longer.
        thread.join(TIMEOUT_S)
        assert not thread.is_alive()
        assert isinstance(outcome[0], AuthError)
        assert not finished.is_set()

        closed = []
        closing = threading.Thread(
            target=lambda: (ws.disconnect(), closed.append(finished.is_set())), daemon=True
        )
        closing.start()
        while ws.is_connected():
            time.sleep(0.005)
        assert closed == []
        let_go.set()
        closing.join(TIMEOUT_S)
        assert closed == [True]
    finally:
        let_go.set()
        disconnect_quietly(ws)
