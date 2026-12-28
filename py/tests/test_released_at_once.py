"""The SDK's threads let go of Python objects at once, with the GIL (#583).

Without it pyo3 puts them on a list, behind a lock that a process forked just
then inherits locked: the child waits for it for good. They then stay alive
until a thread next enters the SDK, which is what these tests look for: once the
work is over, nothing here calls the SDK until the object is gone.
"""
import asyncio
import contextlib
import gc
import sys
import threading
import time
import weakref

import pytest

from tests.rest_loopback import UNAUTHORIZED, RestLoopbackServer
from tests.ws_loopback import (
    REJECTED_API_KEY,
    SILENT_API_KEY,
    InProcessLoopbackServer,
    disconnect_quietly,
    product_ws,
)
from fugle_marketdata import MarketDataError, RestClient

# The last release may come just before the main thread's last call into the
# SDK, which then empties the list: a single round can miss it.
ROUNDS = 30


def assert_released(ref, what):
    deadline = time.monotonic() + 5
    while ref() is not None and time.monotonic() < deadline:
        time.sleep(0.001)
        gc.collect()
    assert ref() is None, f"{what} is still there"


def run_in_a_loop(main):
    """Run ``main()`` in an event loop of its own; a weak reference to that."""
    loop = asyncio.new_event_loop()
    try:
        loop.run_until_complete(main())
    finally:
        loop.close()
    return weakref.ref(loop)


async def cancelled(coroutine):
    task = asyncio.ensure_future(coroutine)
    await asyncio.sleep(0.02)
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task


@pytest.mark.parametrize("outcome", ["result", "error", "cancelled"])
def test_event_loop_of_a_request(outcome):
    over = threading.Event()

    def before_reply(_path):
        if outcome == "cancelled":
            over.wait(10)

    reply = (401, UNAUTHORIZED) if outcome == "error" else (200, {"symbol": "2330"})
    with RestLoopbackServer(*reply, before_reply=before_reply) as server:
        quote = RestClient(api_key="k", base_url=server.url).stock.intraday.quote_async

        async def main():
            if outcome == "cancelled":
                await cancelled(quote("2330"))
            else:
                error = pytest.raises(MarketDataError) if outcome == "error" else contextlib.nullcontext()
                with error:
                    await quote("2330")

        try:
            for _ in range(ROUNDS):
                assert_released(run_in_a_loop(main), "the event loop")
        finally:
            over.set()


def test_event_loop_closed_during_a_request(capfd):
    replies = threading.Semaphore(0)
    with RestLoopbackServer(200, {}, before_reply=lambda _: replies.acquire(timeout=10)) as server:
        quote = RestClient(api_key="k", base_url=server.url).stock.intraday.quote_async

        async def main():
            asyncio.ensure_future(quote("2330"))
            await asyncio.sleep(0.02)

        ref = run_in_a_loop(main)
        printed = ""
        replies.release()
        deadline = time.monotonic() + 10
        while "Event loop is closed" not in printed and time.monotonic() < deadline:
            time.sleep(0.01)
            printed += capfd.readouterr().err
        assert "Event loop is closed" in printed
        # Printing the error left its traceback, and so the loop, here.
        for name in ("last_type", "last_value", "last_traceback", "last_exc"):
            if hasattr(sys, name):
                delattr(sys, name)
        assert_released(ref, "the event loop")


@pytest.fixture
def server():
    with InProcessLoopbackServer() as running:
        yield running


class Callback:
    def __call__(self, *args):
        pass


@pytest.mark.parametrize("product", ["stock", "futopt"])
@pytest.mark.parametrize("key", [REJECTED_API_KEY, SILENT_API_KEY], ids=["rejected", "cancelled"])
def test_client_of_a_failed_async_with(server, product, key):
    """Its callback goes with it."""

    async def main():
        nonlocal ref
        ws = product_ws(server.url, product, api_key=key)
        callback = Callback()
        ref = weakref.ref(callback)
        ws.on("message", callback)
        del callback

        async def enter(ws):
            async with ws:
                pass

        coroutine = enter(ws)
        del ws
        if key == SILENT_API_KEY:
            await cancelled(coroutine)
        else:
            with pytest.raises(MarketDataError):
                await coroutine

    ref = None
    for _ in range(5):
        run_in_a_loop(main)
        assert_released(ref, "the callback")


@pytest.mark.parametrize("product", ["stock", "futopt"])
def test_callbacks_that_the_stream_reader_holds_last(server, product):
    called, go_on = threading.Event(), threading.Event()

    class Slow:
        def __call__(self, *args):
            called.set()
            go_on.wait(10)

    async def main():
        ws = product_ws(server.url, product)
        ws.on("authenticated", callback)
        await ws.connect_async()
        await asyncio.get_running_loop().run_in_executor(None, called.wait, 10)

    callback = Slow()
    ref = weakref.ref(callback)
    with pytest.warns(ResourceWarning):
        run_in_a_loop(main)
        gc.collect()
    del callback
    assert ref() is not None
    go_on.set()
    assert_released(ref, "the callback")


@pytest.mark.parametrize("product", ["stock", "futopt"])
def test_event_loop_of_a_cancelled_wait_for_a_message(server, product):
    ws = product_ws(server.url, product)
    ws.connect()
    try:
        messages = ws.messages()

        async def main():
            with pytest.raises(asyncio.TimeoutError):
                while True:
                    await asyncio.wait_for(messages.__anext__(), 0.05)

        assert_released(run_in_a_loop(main), "the event loop")
    finally:
        disconnect_quietly(ws)
