"""The connection is usable inside the ``authenticated`` callback (#405).

The stream reader used to run that callback as soon as core reported the
authentication, while ``connect()`` / ``connect_async()`` had yet to store the
connection ``subscribe()`` looks for, so it raised ``Not connected``. The
window is narrow and how often it is hit depends on the machine's load, hence
the repeats, and the tests that widen it with the debug build's
``ws_slow_settle``.

The rest checks that the callback waiting for ``connect()`` never leaves
either of them stuck.
"""
import asyncio
import threading

import pytest

from fugle_marketdata import MarketDataError
from tests.ws_loopback import (
    PANIC_ENV,
    REJECTED_API_KEY,
    SILENT_API_KEY,
    TIMEOUT_S,
    LoopbackServer,
    is_debug_build,
    product_ws,
    to_thread,
)

PRODUCTS = [pytest.param("stock", id="stock"), pytest.param("futopt", id="futopt")]

REPEATS = 100

hard_timeout = pytest.mark.timeout(60, method="thread")


@pytest.fixture
def server():
    with LoopbackServer() as srv:
        yield srv


@pytest.fixture
def slow_settle(monkeypatch):
    """Hold every ``connect()`` after core has connected, before the connection
    is stored."""
    if not is_debug_build():
        pytest.skip("release build: no ws_slow_settle")
    monkeypatch.setenv(PANIC_ENV, "ws_slow_settle")


class InAuthenticated:
    """Runs ``body`` in the ``authenticated`` callback and keeps what it
    raised."""

    def __init__(self, ws, body):
        self.done = threading.Event()
        self.error = None
        self._body = body
        ws.on("authenticated", self._run)

    def _run(self, *args):
        try:
            self._body()
        except BaseException as e:  # noqa: BLE001 - asserted by the caller
            self.error = e
        finally:
            self.done.set()


def start_on_connect(ws, thread):
    """Start ``thread`` from the ``connect`` callback; the event returned is
    set once it has, which may be after ``connect()`` returned."""
    started = threading.Event()

    def start(*args):
        thread.start()
        started.set()

    ws.on("connect", start)
    return started


def use_connection(ws):
    ws.subscribe("trades", "2330")
    assert ws.is_connected() is True
    ws.messages()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_subscribe_in_authenticated(server, product):
    failures = []
    for _ in range(REPEATS):
        ws = product_ws(server.url, product)
        callback = InAuthenticated(ws, lambda: use_connection(ws))
        ws.connect()
        assert callback.done.wait(TIMEOUT_S)
        if callback.error is not None:
            failures.append(callback.error)
        ws.disconnect()
    assert not failures, f"{len(failures)} of {REPEATS}: {failures[0]!r}"


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
async def test_subscribe_in_authenticated_of_connect_async(server, product):
    async def subscribe(ws):
        await ws.subscribe_async("books", "2330")

    def body(ws):
        use_connection(ws)
        asyncio.run(subscribe(ws))

    failures = []
    for _ in range(REPEATS):
        ws = product_ws(server.url, product)
        callback = InAuthenticated(ws, lambda ws=ws: body(ws))
        await ws.connect_async()
        assert await to_thread(callback.done.wait, TIMEOUT_S)
        if callback.error is not None:
            failures.append(callback.error)
        await ws.disconnect_async()
    assert not failures, f"{len(failures)} of {REPEATS}: {failures[0]!r}"


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_subscribe_in_authenticated_while_connect_is_slow(server, slow_settle, product):
    ws = product_ws(server.url, product)
    callback = InAuthenticated(ws, lambda: use_connection(ws))
    ws.connect()
    assert callback.done.wait(TIMEOUT_S)
    assert callback.error is None
    ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
async def test_subscribe_in_authenticated_while_connect_async_is_slow(server, slow_settle, product):
    ws = product_ws(server.url, product)
    callback = InAuthenticated(ws, lambda: use_connection(ws))
    await ws.connect_async()
    assert await to_thread(callback.done.wait, TIMEOUT_S)
    assert callback.error is None
    await ws.disconnect_async()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_before_the_connection_is_stored_does_not_hang(server, slow_settle, product):
    # `disconnect()` waits for the reader, which waits for `connect()`.
    # 0.1 s into the 0.2 s delay: after the authentication, before the store
    # (on a stalled machine it may come after it, and `connect()` succeeds).
    ws = product_ws(server.url, product)
    closer = threading.Timer(0.1, ws.disconnect)
    closer.daemon = True
    started = start_on_connect(ws, closer)
    try:
        ws.connect()
    except MarketDataError:
        pass  # aborted by the disconnect
    assert started.wait(TIMEOUT_S)
    closer.join(TIMEOUT_S)
    assert not closer.is_alive(), "disconnect() hung"
    assert ws.is_closed() is True


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_in_authenticated(server, product):
    for _ in range(20):
        ws = product_ws(server.url, product)
        callback = InAuthenticated(ws, ws.disconnect)
        ws.connect()
        assert callback.done.wait(TIMEOUT_S)
        assert callback.error is None
        assert ws.is_closed() is True


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_rejected_login_does_not_hang(server, product):
    ws = product_ws(server.url, product, api_key=REJECTED_API_KEY)
    callback = InAuthenticated(ws, lambda: None)
    with pytest.raises(MarketDataError):
        ws.connect()
    assert not callback.done.is_set()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
async def test_rejected_login_does_not_hang_connect_async(server, product):
    ws = product_ws(server.url, product, api_key=REJECTED_API_KEY)
    callback = InAuthenticated(ws, lambda: None)
    with pytest.raises(MarketDataError):
        await asyncio.wait_for(ws.connect_async(), TIMEOUT_S)
    assert not callback.done.is_set()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_around_authentication_does_not_hang(server, product):
    # From another thread, started by the `connect` callback: it lands before,
    # during or after the authentication, so `disconnect()` may wait on a
    # reader that is in turn waiting on `connect()`.
    for _ in range(REPEATS):
        ws = product_ws(server.url, product)
        closer = threading.Thread(target=ws.disconnect, daemon=True)
        started = start_on_connect(ws, closer)
        try:
            ws.connect()
        except MarketDataError:
            pass  # aborted by the disconnect
        assert started.wait(TIMEOUT_S)
        closer.join(TIMEOUT_S)
        assert not closer.is_alive(), "disconnect() hung"


async def until_in_handshake(connecting):
    # The server never answers this key's `auth`, so the connect stays there.
    await asyncio.sleep(0.3)
    assert not connecting.done()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
async def test_disconnect_during_handshake_does_not_hang(server, product):
    ws = product_ws(server.url, product, api_key=SILENT_API_KEY)
    callback = InAuthenticated(ws, lambda: None)
    connecting = asyncio.ensure_future(ws.connect_async())
    await until_in_handshake(connecting)

    await asyncio.wait_for(ws.disconnect_async(), TIMEOUT_S)
    with pytest.raises(MarketDataError):
        await asyncio.wait_for(connecting, TIMEOUT_S)
    assert not callback.done.is_set()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
async def test_cancelled_connect_async_does_not_hang(server, product):
    ws = product_ws(server.url, product, api_key=SILENT_API_KEY)
    callback = InAuthenticated(ws, lambda: None)
    connecting = asyncio.ensure_future(ws.connect_async())
    await until_in_handshake(connecting)

    connecting.cancel()
    with pytest.raises(asyncio.CancelledError):
        await connecting
    await asyncio.wait_for(ws.disconnect_async(), TIMEOUT_S)
    assert not callback.done.is_set()
