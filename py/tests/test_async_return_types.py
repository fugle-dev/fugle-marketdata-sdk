"""The ``*_async`` methods return an ``asyncio.Future``, and the stub says so.

The stub declared them ``async def``, so a type checker accepted
``asyncio.run(client.x_async())`` and ``asyncio.create_task(...)``, which both
raise.
"""
import ast
import asyncio
import pathlib

import pytest

import fugle_marketdata
from fugle_marketdata import RestClient
from tests.ws_loopback import InProcessLoopbackServer, product_ws

STUB = pathlib.Path(fugle_marketdata.__file__).with_name("__init__.pyi")


def test_the_stub_declares_futures():
    wrong = []
    found = 0
    for cls in ast.parse(STUB.read_text(encoding="utf-8")).body:
        if not isinstance(cls, ast.ClassDef):
            continue
        for fn in cls.body:
            if not getattr(fn, "name", "").endswith("_async"):
                continue
            found += 1
            returns = ast.unparse(fn.returns) if hasattr(ast, "unparse") else "asyncio.Future["
            if not isinstance(fn, ast.FunctionDef) or not returns.startswith("asyncio.Future["):
                wrong.append(f"{cls.name}.{fn.name}")
    assert found > 30
    assert not wrong


async def test_rest_call_returns_a_future(rest_server):
    client = RestClient(api_key="test-key", base_url=rest_server.url)
    future = client.stock.intraday.quote_async("2330")
    assert asyncio.isfuture(future) and not asyncio.iscoroutine(future)
    with pytest.raises(fugle_marketdata.AuthError):
        await asyncio.ensure_future(future)


def test_a_call_needs_a_running_loop():
    client = RestClient(api_key="test-key", base_url="http://127.0.0.1:9")
    with pytest.raises(RuntimeError, match="no running event loop"):
        client.stock.intraday.quote_async("2330")


@pytest.mark.parametrize("product", ["stock", "futopt"])
async def test_websocket_calls_return_futures(product):
    with InProcessLoopbackServer() as srv:
        ws = product_ws(srv.url, product)
        for call in (
            ws.connect_async,
            lambda: ws.subscribe_async("trades", "2330"),
            ws.measure_latency_async,
            ws.disconnect_async,
        ):
            future = call()
            assert asyncio.isfuture(future) and not asyncio.iscoroutine(future)
            await future
