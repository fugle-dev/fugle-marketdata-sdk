"""The ``*_async`` methods return native coroutines, and the stub says so (#446).

They returned an ``asyncio.Future``, which ``asyncio.create_task()``,
``TaskGroup.create_task()`` and ``asyncio.run()`` refuse, and sent the request
when called. A coroutine does nothing until it is awaited or made a task.
"""
import ast
import asyncio
import contextlib
import gc
import inspect
import pathlib
import sys
import threading
import time
import warnings
import weakref

import pytest

import fugle_marketdata
from fugle_marketdata import MarketDataError, RestClient
from tests.rest_loopback import UNAUTHORIZED, RestLoopbackServer
from tests.ws_loopback import InProcessLoopbackServer, disconnect_quietly, product_ws

STUB = pathlib.Path(fugle_marketdata.__file__).with_name("__init__.pyi")
PRODUCTS = ["stock", "futopt"]

# Every REST method: the arguments it requires.
REST = {
    "stock.intraday": {
        "quote": ("2330",), "ticker": ("2330",), "candles": ("2330",), "trades": ("2330",),
        "volumes": ("2330",), "tickers": ("EQUITY",),
    },
    "stock.historical": {"candles": ("2330",), "stats": ("2330",)},
    "stock.snapshot": {"quotes": ("TSE",), "movers": ("TSE",), "actives": ("TSE",)},
    "stock.technical": dict.fromkeys(["sma", "rsi", "kdj", "macd", "bb"], ("2330",)),
    "stock.corporate_actions": dict.fromkeys(
        ["capital_changes", "dividends", "listing_applicants"], ()
    ),
    "stock.ownership": dict.fromkeys(
        ["etf_holdings", "institutional_trades", "director_holdings", "tdcc_distribution"],
        ("2330",),
    ),
    "futopt.intraday": {
        "quote": ("TXFD6",), "ticker": ("TXFD6",), "candles": ("TXFD6",), "trades": ("TXFD6",),
        "volumes": ("TXFD6",), "tickers": ("FUTURE",), "products": ("FUTURE",),
    },
    "futopt.historical": {"candles": ("TXF",), "daily": ("TXF",)},
}
REST_CALLS = [
    (path, name + "_async", args) for path, methods in REST.items() for name, args in methods.items()
]
WS_CALLS = {
    "connect_async": (),
    "disconnect_async": (),
    "subscribe_async": ("trades", "2330"),
    "unsubscribe_async": ("id",),
    "measure_latency_async": (),
}


@pytest.fixture
def server():
    """Answers a request for ``held`` only once the test is over."""
    over = threading.Event()

    def before_reply(path):
        if path.endswith("held"):
            over.wait(10)

    with RestLoopbackServer(200, {"symbol": "2330"}, before_reply=before_reply) as running:
        try:
            yield running
        finally:
            over.set()


@pytest.fixture
def quote(server):
    return RestClient(api_key="test-key", base_url=server.url).stock.intraday.quote_async


def attribute(obj, path):
    for part in path.split("."):
        obj = getattr(obj, part)
    return obj


def async_methods(obj):
    return {name for name in dir(obj) if name.endswith("_async")}


def assert_not_started(call, name):
    """Returns a native coroutine; dropping it warns, naming the method."""
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        coroutine = call()
        assert inspect.iscoroutine(coroutine) and asyncio.iscoroutine(coroutine)
        assert inspect.getcoroutinestate(coroutine) == inspect.CORO_CREATED
        assert not asyncio.isfuture(coroutine)
        del coroutine
        gc.collect()
    # Others may come from what earlier tests left to the garbage collector.
    unawaited = [str(w.message) for w in caught if w.category is RuntimeWarning]
    assert unawaited == ["coroutine '%s' was never awaited" % name]


def test_the_stub_declares_coroutines():
    wrong = []
    found = set()
    for cls in ast.parse(STUB.read_text(encoding="utf-8")).body:
        if not isinstance(cls, ast.ClassDef):
            continue
        for fn in cls.body:
            if not getattr(fn, "name", "").endswith("_async"):
                continue
            found.add((cls.name, fn.name))
            returns = (
                ast.unparse(fn.returns) if hasattr(ast, "unparse") else "Coroutine[Any, Any, "
            )
            if not isinstance(fn, ast.FunctionDef) or not returns.startswith("Coroutine[Any, Any, "):
                wrong.append("%s.%s" % (cls.name, fn.name))
    assert len(found) == len(REST_CALLS) + 2 * len(WS_CALLS)
    assert not wrong


def test_the_tables_are_complete():
    client = RestClient(api_key="test-key")
    for path, methods in REST.items():
        assert async_methods(attribute(client, path)) == {name + "_async" for name in methods}
    for product in PRODUCTS:
        assert async_methods(product_ws("ws://127.0.0.1:9", product)) == set(WS_CALLS)


@pytest.mark.parametrize("path, name, args", REST_CALLS)
def test_rest_method_returns_a_coroutine(server, path, name, args):
    # No event loop runs here, which the call used to need.
    method = attribute(RestClient(api_key="test-key", base_url=server.url), path + "." + name)
    owner = type(method.__self__).__name__
    assert_not_started(lambda: method(*args), "%s.%s" % (owner, name))
    assert server.requests == []
    asyncio.run(method(*args))
    assert len(server.requests) == 1


@pytest.mark.parametrize("product", PRODUCTS)
@pytest.mark.parametrize("name", WS_CALLS)
def test_websocket_method_returns_a_coroutine(product, name):
    ws = product_ws("ws://127.0.0.1:9", product)
    call = getattr(ws, name)
    assert_not_started(lambda: call(*WS_CALLS[name]), "%s.%s" % (type(ws).__name__, name))


@pytest.mark.parametrize("product", PRODUCTS)
def test_websocket_calls_not_awaited_do_nothing(product):
    with InProcessLoopbackServer() as srv:
        ws = product_ws(srv.url, product)

        async def drop(coroutine):
            del coroutine
            await asyncio.sleep(0.1)

        with warnings.catch_warnings():
            warnings.simplefilter("ignore", RuntimeWarning)
            asyncio.run(drop(ws.connect_async()))
            assert srv.connections_accepted == 0
            ws.connect()
            asyncio.run(drop(ws.subscribe_async("trades", "2330")))
            assert srv.subscribe_log == []
            asyncio.run(drop(ws.disconnect_async()))
        assert ws.is_connected()
        ws.disconnect()


@pytest.mark.parametrize("product", PRODUCTS)
def test_websocket_calls_as_tasks(product):
    with InProcessLoopbackServer() as srv:
        ws = product_ws(srv.url, product)

        async def main():
            await asyncio.create_task(ws.connect_async())
            await asyncio.create_task(ws.subscribe_async("trades", "2330"))
            assert await asyncio.wait_for(ws.measure_latency_async(), 10) >= 0
            await asyncio.gather(ws.disconnect_async(), ws.disconnect_async())

        asyncio.run(main())
        assert len(srv.subscribe_log) == 1
        assert ws.is_closed()


@pytest.mark.parametrize("product", PRODUCTS)
async def test_calls_without_a_result_give_none(product):
    # They gave an empty tuple.
    with InProcessLoopbackServer() as srv:
        ws = product_ws(srv.url, product)
        assert await ws.connect_async() is None
        assert await ws.subscribe_async("trades", "2330") is None
        assert await ws.disconnect_async() is None
        # With nothing left to close, too.
        assert await ws.disconnect_async() is None
        async with product_ws(srv.url, product) as client:
            pass
        assert await client.__aexit__(None, None, None) is None


def test_asyncio_run(quote):
    assert asyncio.run(quote("2330")) == {"symbol": "2330"}


async def test_create_task_gather_and_wait_for(quote):
    assert await asyncio.create_task(quote("1")) == {"symbol": "2330"}
    assert await asyncio.gather(quote("2"), quote("3")) == [{"symbol": "2330"}] * 2
    assert await asyncio.wait_for(quote("4"), 10) == {"symbol": "2330"}
    with pytest.raises(asyncio.TimeoutError):
        await asyncio.wait_for(quote("held"), 0.05)


@pytest.mark.skipif(not hasattr(asyncio, "TaskGroup"), reason="Python 3.11 and later")
async def test_task_group(quote):
    async with asyncio.TaskGroup() as group:
        tasks = [group.create_task(quote(symbol)) for symbol in "12"]
    assert [task.result() for task in tasks] == [{"symbol": "2330"}] * 2


async def test_errors_are_raised_when_awaited(rest_server):
    call = RestClient(api_key="test-key", base_url=rest_server.url).stock.intraday.quote_async("2330")
    with pytest.raises(fugle_marketdata.AuthError):
        await call


def test_wrong_arguments_are_raised_by_the_call(quote):
    with pytest.raises(TypeError, match="bogus"):
        quote("2330", bogus=1)
    ws = product_ws("ws://127.0.0.1:9", "stock")
    with pytest.raises(TypeError, match="foo"):
        ws.subscribe_async({"channel": "trades", "symbol": "2330", "foo": 1})


def test_running_it_needs_an_event_loop(quote):
    with pytest.raises(RuntimeError, match="no running event loop"):
        quote("2330").send(None)


async def test_cannot_be_awaited_twice(quote):
    call = quote("2330")
    await call
    with pytest.raises(RuntimeError, match="already awaited"):
        await call


async def test_cancelled_before_it_starts_sends_nothing(server, quote):
    task = asyncio.create_task(quote("2330"))
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    await asyncio.sleep(0.1)
    assert server.requests == []


async def test_cancelled_once_started_has_sent_the_request(server, quote):
    task = asyncio.create_task(quote("held"))
    deadline = time.monotonic() + 10
    while not server.requests:
        assert time.monotonic() < deadline
        await asyncio.sleep(0.01)
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    assert len(server.requests) == 1


@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_async_cancelled_before_it_starts_leaves_the_connection_open(product):
    with InProcessLoopbackServer() as srv:
        ws = product_ws(srv.url, product)
        ws.connect()

        async def main():
            with pytest.raises(asyncio.TimeoutError):
                await asyncio.wait_for(ws.disconnect_async(), 0)
            await asyncio.sleep(0.1)

        asyncio.run(main())
        assert ws.is_connected()
        ws.disconnect()


async def cancel_as_it_completes(call, done):
    """Cancel a task between the result's arrival and its next step."""
    task = asyncio.create_task(call)
    await asyncio.sleep(0)
    # Holds the event loop up, so that the result waits to be handed over.
    deadline = time.monotonic() + 10
    while not done():
        assert time.monotonic() < deadline
        time.sleep(0.01)
    time.sleep(0.3)
    await asyncio.sleep(0)
    assert not task.done()
    assert task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task


async def test_result_is_lost_when_cancelled_as_it_arrives(server, quote):
    # What asyncio does with any task; MIGRATION.md says so.
    await cancel_as_it_completes(quote("2330"), lambda: server.requests)


@pytest.mark.parametrize("product", PRODUCTS)
async def test_connection_stays_open_when_connect_async_is_cancelled_as_it_completes(product):
    with InProcessLoopbackServer() as srv:
        ws = product_ws(srv.url, product)
        try:
            await cancel_as_it_completes(ws.connect_async(), ws.is_connected)
            assert ws.is_connected()
        finally:
            disconnect_quietly(ws)


@pytest.mark.parametrize("product", PRODUCTS)
def test_connect_async_error_is_raised_when_awaited(product):
    call = product_ws("ws://127.0.0.1:1", product).connect_async()
    with pytest.raises(MarketDataError):
        asyncio.run(call)


def test_failed_call_does_not_keep_its_caller_alive():
    """Without the garbage collector: no reference cycle through the traceback."""
    class Held:
        pass

    refs = []

    async def caller(client):
        held = Held()
        refs.append(weakref.ref(held))
        await client.stock.intraday.quote_async("2330")

    async def main(client):
        for _ in range(3):
            with contextlib.suppress(MarketDataError):
                await caller(client)

    gc.disable()
    try:
        with RestLoopbackServer(401, UNAUTHORIZED) as srv:
            client = RestClient(api_key="k", base_url=srv.url)
            asyncio.run(main(client))
        # What the SDK's threads let go of is released as the SDK is next called.
        deadline = time.monotonic() + 5
        while any(ref() for ref in refs) and time.monotonic() < deadline:
            client.stock.intraday.quote_async("2330").close()
            time.sleep(0.01)
        assert [ref() for ref in refs] == [None] * 3
    finally:
        gc.enable()


@pytest.mark.parametrize("end", ["fails", "completes", "closed"])
@pytest.mark.parametrize("product", PRODUCTS)
def test_call_lets_go_of_its_client(product, end):
    """Only one refused while the program exits keeps what it holds (#563)."""
    ws = product_ws("ws://127.0.0.1:1", product)
    before = sys.getrefcount(ws)
    calls = [ws.disconnect_async() for _ in range(20)]
    assert sys.getrefcount(ws) == before + 20
    for call in calls:
        if end == "fails":
            with pytest.raises(RuntimeError, match="no running event loop"):
                call.send(None)
        elif end == "completes":
            asyncio.run(call)
        else:
            call.close()
    del call, calls
    assert sys.getrefcount(ws) == before


@pytest.mark.filterwarnings("ignore::ResourceWarning")
def test_loop_that_never_ran_the_result_is_collected(server, quote):
    loop = asyncio.new_event_loop()
    task = loop.create_task(quote("2330"))
    loop.run_until_complete(asyncio.sleep(0))
    ref = weakref.ref(loop)
    deadline = time.monotonic() + 5
    while not server.requests and time.monotonic() < deadline:
        time.sleep(0.01)
    time.sleep(0.3)  # until the result is with the loop, which has stopped
    del loop, task
    # What the SDK's threads let go of is released as the SDK is next called.
    while ref() is not None and time.monotonic() < deadline + 5:
        quote("2330").close()
        gc.collect()
    assert ref() is None
