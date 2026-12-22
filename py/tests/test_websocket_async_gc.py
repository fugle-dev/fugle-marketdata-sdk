"""An async client dropped without `disconnect_async()` closes its connection
and warns (#388). One connected with the blocking `connect()` stays connected
instead (#416).

Its connection runs on a runtime that outlives every client, so nothing but
the drop itself ends it.
"""
import asyncio
import gc
import subprocess
import sys
import textwrap
import time
import warnings

import pytest

from fugle_marketdata import ReconnectConfig, WebSocketClient
from tests.ws_loopback import InProcessLoopbackServer

SUBSCRIPTIONS = {
    "stock": {"channel": "trades", "symbol": "2330"},
    "futopt": {"channel": "trades", "symbol": "TXF1!", "afterHours": True},
}
TIMEOUT_S = 5

pytestmark = [
    pytest.mark.timeout(30, method="thread"),
    pytest.mark.parametrize("product", ["stock", "futopt"]),
]


def wait_until(condition):
    deadline = time.monotonic() + TIMEOUT_S
    while not condition():
        assert time.monotonic() < deadline, "timed out"
        time.sleep(0.01)


async def async_wait_until(condition):
    await asyncio.get_running_loop().run_in_executor(None, wait_until, condition)


class Calls:
    """Counts the `data` messages and lists the lifecycle callbacks run."""

    def __init__(self, client):
        self.data = 0
        self.lifecycle = []
        client.on("message", self._message)
        for event in ("disconnect", "reconnect", "error"):
            client.on(event, lambda *args, event=event: self.lifecycle.append(event))

    def _message(self, msg):
        self.data += msg.get("event") == "data"


def make_client(srv, product, **kwargs):
    return getattr(WebSocketClient(api_key="test-key", base_url=srv.url, **kwargs), product)


async def connect_and_drop(srv, product):
    client = make_client(srv, product)
    calls = Calls(client)
    await client.connect_async()
    await client.subscribe_async(SUBSCRIPTIONS[product])
    await async_wait_until(lambda: calls.data > 0)
    assert srv.open_connections == 1
    return calls


def unclosed(caught):
    return [
        w for w in caught
        if issubclass(w.category, ResourceWarning) and "unclosed WebSocket connection" in str(w.message)
    ]


async def assert_closed_silently(srv, calls):
    await async_wait_until(lambda: srv.open_connections == 0)
    # A callback already running when the client went may still have counted.
    await asyncio.sleep(0.1)
    delivered = calls.data
    await asyncio.sleep(0.3)
    assert calls.data == delivered
    assert calls.lifecycle == []
    assert srv.connections_accepted == 1


async def test_dropped_client_closes_its_connection(product):
    with InProcessLoopbackServer(flood=True) as srv, warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        calls = await connect_and_drop(srv, product)
        gc.collect()
        await assert_closed_silently(srv, calls)
        assert len(unclosed(caught)) == 1


def test_client_dropped_after_its_event_loop_closed(product):
    with InProcessLoopbackServer(flood=True) as srv, warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        kept = []

        async def main():
            client = make_client(srv, product)
            kept.append(client)
            await client.connect_async()

        asyncio.run(main())
        assert srv.open_connections == 1
        assert unclosed(caught) == []

        kept.clear()
        gc.collect()
        wait_until(lambda: srv.open_connections == 0)
        assert len(unclosed(caught)) == 1


async def test_client_dropped_while_connecting(product):
    # Only the awaitable is left by the time the connection is up.
    with InProcessLoopbackServer() as srv, warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        await make_client(srv, product).connect_async()
        gc.collect()
        await async_wait_until(lambda: srv.open_connections == 0)
        assert srv.connections_accepted == 1
        assert len(unclosed(caught)) == 1


async def test_dropped_client_does_not_reconnect(product):
    reconnect = ReconnectConfig(max_attempts=5, initial_delay_ms=500, max_delay_ms=500)
    with InProcessLoopbackServer() as srv, warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        client = make_client(srv, product, reconnect=reconnect)
        calls = Calls(client)
        await client.connect_async()
        srv.drop_connections()
        await async_wait_until(lambda: "reconnect" in calls.lifecycle)
        del client
        gc.collect()
        await asyncio.sleep(1.2)
        assert srv.connections_accepted == 1
        assert len(unclosed(caught)) == 1


async def test_client_dropped_as_its_connection_is_lost(product):
    # As soon as the loss is reported, whether or not the reconnect has been:
    # with one to follow, the client is unclosed all the same.
    reconnect = ReconnectConfig(max_attempts=3, initial_delay_ms=500, max_delay_ms=500)
    with InProcessLoopbackServer() as srv, warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        client = make_client(srv, product, reconnect=reconnect)
        calls = Calls(client)
        await client.connect_async()
        srv.drop_connections()
        await async_wait_until(lambda: "disconnect" in calls.lifecycle)
        del client
        gc.collect()
        assert len(unclosed(caught)) == 1
        await asyncio.sleep(1.2)
        assert srv.connections_accepted == 1


async def test_messages_iterator_ends_with_its_client(product):
    with InProcessLoopbackServer(flood=True) as srv, warnings.catch_warnings():
        warnings.simplefilter("ignore", ResourceWarning)
        client = make_client(srv, product)
        await client.connect_async()
        await client.subscribe_async(SUBSCRIPTIONS[product])
        messages = client.messages()
        await messages.__anext__()
        del client
        gc.collect()

        async def drain():
            async for _ in messages:
                pass

        await asyncio.wait_for(drain(), TIMEOUT_S)
        await async_wait_until(lambda: srv.open_connections == 0)


@pytest.mark.parametrize("how", ["disconnect_async", "async with", "disconnect", "server close"])
async def test_no_warning_once_the_connection_is_closed(product, how):
    with InProcessLoopbackServer() as srv, warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        client = make_client(srv, product, reconnect=ReconnectConfig.disabled())
        calls = Calls(client)
        if how == "async with":
            async with client:
                pass
        else:
            await client.connect_async()
            if how == "disconnect_async":
                await client.disconnect_async()
            elif how == "disconnect":
                client.disconnect()
            else:
                srv.close_connections(1000, "bye")
        await async_wait_until(lambda: "disconnect" in calls.lifecycle)
        del client
        gc.collect()
        await asyncio.sleep(0.1)
        assert unclosed(caught) == []
        assert calls.lifecycle.count("disconnect") == 1


async def test_warning_leaves_the_exception_being_raised(product):
    # The client is on the stack the KeyError unwinds, so it is freed with
    # that exception set.
    with InProcessLoopbackServer() as srv, warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        client = make_client(srv, product)
        await client.connect_async()
        holder = [client]
        del client
        with pytest.raises(KeyError, match="boom"):
            [holder.pop(), {}["boom"]]
        await async_wait_until(lambda: srv.open_connections == 0)
        assert len(unclosed(caught)) == 1


def test_blocking_client_stays_connected_and_does_not_warn(product):
    # 2.x code that drops its client keeps receiving (#416).
    with InProcessLoopbackServer() as srv, warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        client = make_client(srv, product)
        calls = Calls(client)
        client.connect()
        del client
        gc.collect()
        time.sleep(0.3)
        assert srv.open_connections == 1
        srv.close_connections(1000, "bye")
        wait_until(lambda: "disconnect" in calls.lifecycle)
        assert [w for w in caught if issubclass(w.category, ResourceWarning)] == []


ERROR_SCRIPT = textwrap.dedent("""
    import asyncio, gc, sys
    from fugle_marketdata import WebSocketClient

    async def main():
        client = getattr(WebSocketClient(api_key="test-key", base_url=sys.argv[1]), sys.argv[2])
        await client.connect_async()
        del client
        gc.collect()
        print("still running")

    asyncio.run(main())
""")


def test_warning_as_error_does_not_break_the_program(product):
    # As for any finalizer, `-W error` reports it as unraisable.
    with InProcessLoopbackServer() as srv:
        args = [sys.executable, "-W", "error::ResourceWarning", "-c", ERROR_SCRIPT, srv.url, product]
        result = subprocess.run(args, capture_output=True, text=True, timeout=20)
        assert result.returncode == 0, result.stderr
        assert "still running" in result.stdout
        assert "unclosed WebSocket connection" in result.stderr
