"""``unsubscribe_async()`` is ``unsubscribe()`` for asyncio code (#489)."""
import asyncio
import inspect
import time

import pytest

from fugle_marketdata import MarketDataError, WebSocketClient
from tests.ws_loopback import TIMEOUT_S, InProcessLoopbackServer, product_ws

hard_timeout = pytest.mark.timeout(20, method="thread")

# product, symbol, kwarg, dict key, id suffix of the modifier
PRODUCTS = [
    pytest.param("stock", "2330", "odd_lot", "oddLot", id="stock"),
    pytest.param("futopt", "TXF1!", "after_hours", "afterHours", id="futopt"),
]


async def wait_for_unsubscribes(srv, count):
    deadline = time.monotonic() + TIMEOUT_S
    while len(srv.unsubscribe_data) < count:
        assert time.monotonic() < deadline, f"no {count} unsubscribe frames within {TIMEOUT_S}s"
        await asyncio.sleep(0.01)
    return srv.unsubscribe_data


@hard_timeout
@pytest.mark.parametrize("product, symbol, kwarg, key", PRODUCTS)
async def test_sends_what_unsubscribe_sends(product, symbol, kwarg, key):
    calls = [
        (("id-1",), {}),
        ((), {"ids": ["id-1", "id-2"]}),
        (({"id": "id-1"},), {}),
        (({"ids": ["id-1", "id-2"]},), {}),
        ((), {"channel": "trades", "symbol": symbol}),
        ((), {"channel": "trades", "symbols": [symbol], kwarg: True}),
        (({"channel": "books", "symbol": symbol, key: True},), {}),
    ]
    with InProcessLoopbackServer() as srv:
        ws = product_ws(srv.url, product)
        async with ws:
            for args, kwargs in calls:
                assert await ws.unsubscribe_async(*args, **kwargs) is None
            sent = list(await wait_for_unsubscribes(srv, len(calls)))
            for args, kwargs in calls:
                ws.unsubscribe(*args, **kwargs)
            assert (await wait_for_unsubscribes(srv, 2 * len(calls)))[len(calls):] == sent


@hard_timeout
@pytest.mark.parametrize("product, symbol, kwarg, key", PRODUCTS)
async def test_undoes_subscribe_async(product, symbol, kwarg, key):
    with InProcessLoopbackServer() as srv:
        ws = product_ws(srv.url, product)
        async with ws:
            await ws.subscribe_async("trades", symbol, **{kwarg: True})
            await ws.subscribe_async("books", symbol)
            assert len(ws.local_subscriptions()) == 2
            await ws.unsubscribe_async(channel="trades", symbol=symbol, **{kwarg: True})
            await ws.unsubscribe_async({"channel": "books", "symbol": symbol})
            assert ws.local_subscriptions() == []


@pytest.mark.parametrize("product, symbol, kwarg, key", PRODUCTS)
async def test_errors_come_when_subscribe_async_raises_them(product, symbol, kwarg, key):
    ws = getattr(WebSocketClient(api_key="k"), product)
    # The shape of the call: at once, under the method's own name.
    with pytest.raises(TypeError, match=r"^unsubscribe_async\(dict\): unknown key 'foo'"):
        ws.unsubscribe_async({"id": "a", "foo": 1})
    with pytest.raises(TypeError, match=r"^unsubscribe_async\(dict\): unknown key 'foo'"):
        ws.unsubscribe_async({"channel": "trades", "symbol": symbol, "foo": 1})
    with pytest.raises(ValueError, match=r"^unsubscribe_async\(\) requires either"):
        ws.unsubscribe_async()
    with pytest.raises(MarketDataError) as err:
        ws.unsubscribe_async("a", channel="trades", symbol=symbol)
    assert err.value.code == 1005
    # The channel, then the connection: on await.
    unknown = ws.unsubscribe_async(channel="nope", symbol=symbol)
    with pytest.raises(MarketDataError) as err:
        await unknown
    assert err.value.code == 1005
    with pytest.raises(RuntimeError, match="Not connected"):
        await ws.unsubscribe_async("a")


@hard_timeout
@pytest.mark.parametrize("product, symbol, kwarg, key", PRODUCTS)
async def test_is_a_coroutine_that_does_nothing_until_awaited(product, symbol, kwarg, key):
    with InProcessLoopbackServer() as srv:
        ws = product_ws(srv.url, product)
        async with ws:
            await ws.subscribe_async("trades", symbol)
            coroutine = ws.unsubscribe_async(channel="trades", symbol=symbol)
            assert inspect.iscoroutine(coroutine)
            await asyncio.sleep(0.05)
            assert len(ws.local_subscriptions()) == 1
            await asyncio.create_task(coroutine)
            assert ws.local_subscriptions() == []
