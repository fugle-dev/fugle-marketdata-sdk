"""``with ws.stock as client:`` connects on entry and disconnects on exit, as
``async with`` does (#489)."""
import _thread
import signal
import textwrap
import threading
import time

import pytest

from fugle_marketdata import AuthError, WebSocketError
from tests.exit_child import run_child
from tests.ws_loopback import (
    REJECTED_API_KEY,
    SILENT_API_KEY,
    TIMEOUT_S,
    InProcessLoopbackServer,
    Recorder,
    disconnect_quietly,
    product_ws,
)

PRODUCTS = [pytest.param("stock", id="stock"), pytest.param("futopt", id="futopt")]

pytestmark = [
    pytest.mark.timeout(60, method="thread"),
    pytest.mark.parametrize("product", PRODUCTS),
]


@pytest.fixture
def server():
    with InProcessLoopbackServer() as srv:
        yield srv


def wait_until(predicate, what):
    deadline = time.monotonic() + TIMEOUT_S
    while not predicate():
        assert time.monotonic() < deadline, f"no {what} within {TIMEOUT_S}s"
        time.sleep(0.01)


def test_connects_yields_the_client_and_closes(server, product):
    ws = product_ws(server.url, product)
    rec = Recorder(ws)
    with ws as entered:
        assert entered is ws
        assert ws.is_connected()
        assert rec.names() == ["connect", "authenticated"]
    assert ws.is_closed()
    assert not ws.is_connected()
    # As after disconnect(): its callback has run.
    assert rec.names() == ["connect", "authenticated", "disconnect"]
    assert ws.last_disconnect.intent == "client"


@pytest.mark.parametrize("error", [ValueError("in the block"), KeyboardInterrupt()], ids=["error", "ctrl-c"])
def test_an_exception_in_the_block_closes_and_is_raised(server, product, error):
    ws = product_ws(server.url, product)
    with pytest.raises(type(error)) as raised:
        with ws:
            raise error
    assert raised.value is error
    assert error.__context__ is None
    assert ws.is_closed()
    wait_until(lambda: server.open_connections == 0, "close")


def test_a_failed_connect_is_raised_and_the_block_does_not_run(server, product):
    ws = product_ws(server.url, product, api_key=REJECTED_API_KEY)
    with pytest.raises(AuthError):
        with ws:
            pytest.fail("the block ran")
    assert not ws.is_connected()


def test_the_client_can_be_used_again(server, product):
    ws = product_ws(server.url, product)
    for _ in range(2):
        with ws:
            assert ws.is_connected()
        assert ws.is_closed()


def test_disconnect_in_the_block(server, product):
    ws = product_ws(server.url, product)
    rec = Recorder(ws)
    with ws:
        ws.disconnect()
    assert rec.names().count("disconnect") == 1


def test_a_client_already_connected_is_refused_and_stays_connected(server, product):
    ws = product_ws(server.url, product)
    ws.connect()
    try:
        with pytest.raises(WebSocketError) as err:
            with ws:
                pytest.fail("the block ran")
        assert err.value.code == 2011
        assert ws.is_connected()
    finally:
        disconnect_quietly(ws)


def test_leaving_the_block_releases_the_gil(server, product):
    """The server, in this process, answers the Close only after another thread
    has run while the block was being left."""
    ws = product_ws(server.url, product)
    released = []

    def release():
        if server.wait_close_held(TIMEOUT_S):
            released.append(True)
        server.release_close()

    thread = threading.Thread(target=release)
    with ws:
        server.hold_next_close()
        thread.start()
    thread.join(TIMEOUT_S)
    assert released == [True]
    assert ws.is_closed()


def test_leaves_with_an_iterator_not_read_to_the_end(server, product):
    symbol = {"stock": "2330", "futopt": "TXF1!"}[product]
    ws = product_ws(server.url, product)
    with ws as client:
        client.subscribe("trades", symbol)
        messages = client.messages()
        for msg in messages:
            if msg["event"] == "data":
                break
    assert ws.is_closed()


def test_a_connect_aborted_on_entry_can_be_entered_again(server, product):
    """As for ``connect()`` (#461)."""
    ws = product_ws(server.url, product, api_key=SILENT_API_KEY)
    rec = Recorder(ws)
    errors = []

    def enter():
        try:
            with ws:
                errors.append("the block ran")
        except WebSocketError as e:
            errors.append(e.code)

    for attempt in (1, 2):
        thread = threading.Thread(target=enter, daemon=True)
        thread.start()
        wait_until(lambda: rec.names().count("connect") == attempt, "connect")
        ws.disconnect()
        thread.join(TIMEOUT_S)
        assert errors == [2010] * attempt


@pytest.mark.parametrize("how", ["with", "connect"])
def test_ctrl_c_during_the_callback_closes_the_connection(server, product, how):
    """Also after a plain ``connect()`` (#498). Ctrl+C does not wait for the
    callback that holds the call up."""
    ws = product_ws(server.url, product)
    release = threading.Event()

    def hold(*_):
        _thread.interrupt_main()
        release.wait(TIMEOUT_S * 4)

    ws.on("authenticated", hold)
    # The tests may run where SIGINT is ignored.
    previous = signal.signal(signal.SIGINT, signal.default_int_handler)
    try:
        start = time.monotonic()
        with pytest.raises(KeyboardInterrupt):
            if how == "connect":
                ws.connect()
            else:
                with ws:
                    pytest.fail("the block ran")
        assert time.monotonic() - start < TIMEOUT_S * 2
        assert not release.is_set()
        assert ws.is_closed()
        wait_until(lambda: server.open_connections == 0, "close")
    finally:
        release.set()
        signal.signal(signal.SIGINT, previous)
        disconnect_quietly(ws)
    ws.off("authenticated")
    with ws:
        assert ws.is_connected()


def test_an_uncaught_exception_ends_the_program(server, product):
    """A connection left open by ``connect()`` keeps the program running."""
    script = textwrap.dedent(f"""
        import sys
        from fugle_marketdata import WebSocketClient
        with WebSocketClient(api_key="k", base_url=sys.argv[1]).{product}:
            raise SystemExit("left the block")
    """)
    returncode, _, err = run_child(script, server.url)
    assert returncode == 1
    assert err.strip() == "left the block"
