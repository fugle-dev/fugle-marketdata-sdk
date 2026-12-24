"""A call whose symbols are all blank is refused, like ``symbols=[]`` (#521).

``subscribe("trades", "")`` used to return as if it had worked and send
``"symbols": []``, so no data ever came. The check runs before the connection
is looked at. Next to a real symbol a blank one is dropped, as in the other
languages.
"""
import asyncio
import time

import pytest

from fugle_marketdata import WebSocketClient
from tests.ws_loopback import InProcessLoopbackServer, disconnect_quietly, product_ws

hard_timeout = pytest.mark.timeout(20, method="thread")

PRODUCTS = ["stock", "futopt"]
BLANK = ["", " ", "\t\n", "\u3000"]
BLANK_LISTS = [[""], ["", "  "]]

# Every way to name symbols, as (args, kwargs) of subscribe / unsubscribe.
SUBSCRIBE_SHAPES = (
    [(("trades", s), {}) for s in BLANK]
    + [(("trades",), {"symbols": v}) for v in BLANK_LISTS]
    + [(({"channel": "trades", "symbol": s},), {}) for s in BLANK]
    + [(({"channel": "trades", "symbols": v},), {}) for v in BLANK_LISTS]
)
UNSUBSCRIBE_SHAPES = (
    [((), {"channel": "trades", "symbol": s}) for s in BLANK]
    + [((), {"channel": "trades", "symbols": v}) for v in BLANK_LISTS]
    + [(({"channel": "trades", "symbol": s},), {}) for s in BLANK]
    + [(({"channel": "trades", "symbols": v},), {}) for v in BLANK_LISTS]
)
CALLS = [
    pytest.param(method, args, kwargs, id=f"{method}-{args}-{kwargs}")
    for method, shapes in (
        ("subscribe", SUBSCRIBE_SHAPES),
        ("subscribe_async", SUBSCRIBE_SHAPES),
        ("unsubscribe", UNSUBSCRIBE_SHAPES),
        ("unsubscribe_async", UNSUBSCRIBE_SHAPES),
    )
    for args, kwargs in shapes
]


def invoke(client, method, args, kwargs):
    result = getattr(client, method)(*args, **kwargs)
    if method.endswith("_async"):

        async def run():
            return await result

        asyncio.run(run())


@pytest.fixture
def ws(mock_api_key):
    return WebSocketClient(api_key=mock_api_key)


@pytest.mark.parametrize("product", PRODUCTS)
@pytest.mark.parametrize("method, args, kwargs", CALLS)
def test_blank_symbols_are_a_value_error_before_connecting(ws, product, method, args, kwargs):
    with pytest.raises(ValueError, match="at least one symbol is required"):
        invoke(getattr(ws, product), method, args, kwargs)


@pytest.mark.parametrize("product", PRODUCTS)
def test_a_blank_subscription_id_is_not_a_symbol(ws, product):
    client = getattr(ws, product)
    for call in (
        lambda: client.unsubscribe(""),
        lambda: client.unsubscribe(ids=[""]),
        lambda: client.unsubscribe({"id": ""}),
        lambda: client.unsubscribe({"ids": [""]}),
    ):
        with pytest.raises(RuntimeError, match="Not connected"):
            call()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_blank_calls_send_nothing_and_blanks_next_to_a_symbol_are_dropped(product):
    with InProcessLoopbackServer() as srv:
        client = product_ws(srv.url, product)
        try:
            client.connect()
            for method, args, kwargs in (
                ("subscribe", ("trades", ""), {}),
                ("subscribe", ("trades",), {"symbols": [""]}),
                ("unsubscribe", (), {"channel": "trades", "symbols": [""]}),
            ):
                with pytest.raises(ValueError):
                    invoke(client, method, args, kwargs)
            client.subscribe("trades", symbols=["2330", ""])
            client.subscribe({"channel": "books", "symbols": [" 2330 ", " ", "2317"]})

            deadline = time.monotonic() + 5
            while len(srv.subscribe_data) < 2 and time.monotonic() < deadline:
                time.sleep(0.02)
            # Frames arrive in order, so one for a refused call would be here.
            assert srv.subscribe_data == [
                {"channel": "trades", "symbol": "2330"},
                {"channel": "books", "symbols": ["2330", "2317"]},
            ]
            assert srv.unsubscribe_data == []
            assert sorted(client.local_subscriptions()) == ["books:2317", "books:2330", "trades:2330"]
        finally:
            disconnect_quietly(client)
