"""The 2.x parameter names of the WebSocket client still work (#415):
``on(event=, listener=)``, ``subscribe(params=)``, ``unsubscribe(params=)``
and ``ping(message=)``.
"""
import pytest

from tests.ws_loopback import TIMEOUT_S, InProcessLoopbackServer, product_ws

PRODUCTS = [pytest.param("stock", id="stock"), pytest.param("futopt", id="futopt")]

SUBSCRIPTION = {"channel": "trades", "symbol": "2330"}


@pytest.fixture
def server():
    with InProcessLoopbackServer() as srv:
        yield srv


def received(ws, event, **where):
    """The next message of ``event`` from ``messages()``."""
    iterator = ws.messages()
    while True:
        message = iterator.recv_timeout(TIMEOUT_S * 1000)
        assert message is not None, f"no {event!r}"
        if message["event"] == event:
            return message


@pytest.mark.parametrize("product", PRODUCTS)
def test_2x_names(server, product):
    ws = product_ws(server.url, product)
    frames = []
    ws.on(event="authenticated", listener=frames.append)
    ws.connect()
    assert len(frames) == 1

    ws.subscribe(params=SUBSCRIPTION)
    sub_id = received(ws, "subscribed")["data"]["id"]
    ws.unsubscribe(params={"id": sub_id})
    ws.ping(message="hello")
    assert received(ws, "pong")["data"]["state"] == "hello"

    assert server.subscribe_data == [SUBSCRIPTION]
    assert server.unsubscribe_data == [{"id": sub_id}]
    ws.disconnect()


@pytest.mark.parametrize("product", PRODUCTS)
def test_3x_keyword_names(server, product):
    ws = product_ws(server.url, product)
    frames = []
    ws.on("authenticated", callback=frames.append)
    ws.connect()
    assert len(frames) == 1
    ws.subscribe(channel="trades", symbol="2330")
    sub_id = received(ws, "subscribed")["data"]["id"]
    ws.unsubscribe(subscription_id=sub_id)
    ws.ping(state="hello")
    assert received(ws, "pong")["data"]["state"] == "hello"
    ws.disconnect()


@pytest.mark.parametrize("product", PRODUCTS)
def test_both_names_is_a_type_error(server, product):
    ws = product_ws(server.url, product)
    calls = [
        lambda: ws.on("message", print, listener=print),
        lambda: ws.subscribe(SUBSCRIPTION, params=SUBSCRIPTION),
        lambda: ws.subscribe(channel="trades", params=SUBSCRIPTION),
        lambda: ws.unsubscribe("id", params="id"),
        lambda: ws.ping("a", message="b"),
    ]
    for call in calls:
        with pytest.raises(TypeError, match="same argument"):
            call()


@pytest.mark.parametrize("product", PRODUCTS)
def test_missing_argument_errors(server, product):
    ws = product_ws(server.url, product)
    with pytest.raises(TypeError, match=r"on\(\) missing 1 required positional argument: 'callback'"):
        ws.on("message")
    with pytest.raises(TypeError, match=r"subscribe\(\) missing 1 required positional argument: 'channel'"):
        ws.subscribe()
    with pytest.raises(ValueError, match="requires either `subscription_id` or `ids`"):
        ws.unsubscribe()
