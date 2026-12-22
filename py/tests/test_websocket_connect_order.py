"""``connect()`` returns after ``authenticated`` has been handled (#415).

2.x ran the ``authenticated`` listeners, and gave the message to ``message``,
before ``connect()`` returned, so code on the next line could use what they set
up. The rest checks that waiting for them never leaves ``connect()`` stuck.
"""
import json
import threading
import time

import pytest

from fugle_marketdata import MarketDataError
from tests.ws_loopback import TIMEOUT_S, InProcessLoopbackServer, product_ws

PRODUCTS = [pytest.param("stock", id="stock"), pytest.param("futopt", id="futopt")]

hard_timeout = pytest.mark.timeout(60, method="thread")

# Long enough that a `connect()` not waiting would return first.
SLOW_S = 0.05


@pytest.fixture
def server():
    with InProcessLoopbackServer() as srv:
        yield srv


def slow(record, name, then=None):
    def callback(*args):
        time.sleep(SLOW_S)
        if then is not None:
            then()
        record.append(name)

    return callback


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_returns_after_authenticated_callbacks_and_message(server, product):
    for _ in range(5):
        ws = product_ws(server.url, product)
        done = []
        ws.on("authenticated", slow(done, "authenticated"))
        ws.on("authenticated", slow(done, "authenticated-2"))
        ws.on("raw_message", slow(done, "raw_message"))
        ws.on("message", lambda msg: done.append(msg["event"]))
        ws.connect()
        assert done == ["authenticated", "authenticated-2", "raw_message", "authenticated"]
        ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_returns_after_a_message_callback_alone(server, product):
    ws = product_ws(server.url, product)
    got = []

    def message(text):
        time.sleep(SLOW_S)
        got.append(json.loads(text)["event"])

    ws.on("raw_message", message)
    ws.connect()
    assert got == ["authenticated"]
    ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_returns_without_callbacks_or_a_reader(server, product):
    ws = product_ws(server.url, product)
    ws.connect()
    # The message waits for `messages()`.
    assert next(iter(ws.messages()))["event"] == "authenticated"
    ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_returns_when_the_callback_raises(server, product):
    ws = product_ws(server.url, product)
    errors = []

    def broken(frame):
        raise ValueError("broken")

    ws.on("authenticated", broken)
    ws.on("error", errors.append)
    ws.connect()
    assert len(errors) == 1
    ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_in_the_callback(server, product):
    ws = product_ws(server.url, product)
    done = []

    def stop(frame):
        ws.disconnect()
        time.sleep(SLOW_S)
        done.append("stopped")

    ws.on("authenticated", stop)
    ws.connect()
    assert done == ["stopped"]
    assert ws.is_closed() is True


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_and_connect_in_the_callback(server, product):
    # The inner `connect()` runs on the first reader and waits for the second.
    ws = product_ws(server.url, product)
    done = []

    def again(frame):
        first = not done
        done.append("authenticated")
        if first:
            ws.disconnect()
            ws.connect()
            done.append("reconnected")

    ws.on("authenticated", again)
    ws.connect()
    assert done == ["authenticated", "authenticated", "reconnected"]
    ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_connect_from_a_disconnect_callback(server, product):
    ws = product_ws(server.url, product)
    done = []
    finished = threading.Event()

    def reconnect(code, reason):
        ws.on("authenticated", slow(done, "authenticated"))
        ws.off("disconnect")
        ws.connect()
        done.append("returned")
        finished.set()

    ws.on("disconnect", reconnect)
    ws.connect()
    server.drop_connections()
    assert finished.wait(TIMEOUT_S)
    assert done == ["authenticated", "returned"]
    ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_from_another_thread_meanwhile(server, product):
    ws = product_ws(server.url, product)
    inside = threading.Event()
    done = []

    def held(frame):
        inside.set()
        time.sleep(0.2)
        done.append("authenticated")

    def close():
        assert inside.wait(TIMEOUT_S)
        ws.disconnect()
        done.append("disconnected")

    closer = threading.Thread(target=close, daemon=True)
    closer.start()
    ws.on("authenticated", held)
    ws.connect()
    assert "authenticated" in done
    closer.join(TIMEOUT_S)
    assert not closer.is_alive(), "disconnect() hung"
    assert ws.is_closed() is True


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_connection_lost_meanwhile(server, product):
    ws = product_ws(server.url, product)
    done = []
    ws.on("authenticated", slow(done, "authenticated", then=lambda: done or server.drop_connections()))
    ws.connect()
    assert done[0] == "authenticated"
    ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_message_dropped_by_a_full_buffer(server, product):
    # The server's frame may be dropped; `connect()` returns all the same.
    ws = product_ws(server.url, product, message_buffer=1, message_overflow="drop_oldest")
    ws.on("authenticated", lambda frame: time.sleep(SLOW_S))
    ws.connect()
    ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_failed_connect_still_raises(server, product):
    server.reject_auth()
    ws = product_ws(server.url, product)
    with pytest.raises(MarketDataError):
        ws.connect()
