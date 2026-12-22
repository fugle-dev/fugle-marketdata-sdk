"""The program exits cleanly with REST ``*_async()`` calls still pending (#397).

Completing or cancelling one used to enter Python from an SDK thread while the
interpreter was being finalized. See ``test_websocket_exit.py`` for the same on
WebSocket (#395).
"""
import random
import textwrap
import threading
import time
from concurrent.futures import ThreadPoolExecutor

import pytest

from tests.exit_child import CHILD_TIMEOUT_S, assert_clean, run_child
from tests.rest_loopback import UNAUTHORIZED, RestLoopbackServer

RUNS = 20
QUOTE = {"symbol": "2330", "bids": [{"price": i, "size": i} for i in range(50)]}

CLIENT = textwrap.dedent("""
    import asyncio, sys, threading
    from fugle_marketdata import RestClient
    client = RestClient(api_key="k", base_url=sys.argv[1])
    quote = client.stock.intraday.quote_async
    async def first_of(*symbols):
        calls = [asyncio.ensure_future(quote(s)) for s in symbols]
        await asyncio.wait(calls, return_when=asyncio.FIRST_COMPLETED)
        return calls
""")

# `asyncio.run()` cancels the calls still pending.
CANCELLED = CLIENT + textwrap.dedent("""
    asyncio.run(first_of("fast", *["slow"] * 9))
""")

CANCELLED_AT_ONCE = CLIENT + textwrap.dedent("""
    async def main():
        calls = [asyncio.ensure_future(quote("slow")) for _ in range(10)]
        await asyncio.sleep(0)
    asyncio.run(main())
""")

# On a loop neither running nor closed: answered as the program ends.
ANSWERED = CLIENT + textwrap.dedent("""
    loop = asyncio.new_event_loop()
    calls = loop.run_until_complete(first_of("fast", *["slow"] * 9))
""")

DAEMON_THREAD = CLIENT + textwrap.dedent("""
    answered = threading.Event()
    async def work():
        while True:
            await asyncio.gather(*(quote("slow") for _ in range(9)))
            answered.set()
    threading.Thread(target=lambda: asyncio.run(work()), daemon=True).start()
    assert answered.wait(15)
""")


def delay_slow(path):
    if path.endswith("slow"):
        time.sleep(random.uniform(0.002, 0.06))


@pytest.mark.timeout(180, method="thread")
@pytest.mark.parametrize(
    "script, status, body",
    [
        pytest.param(CANCELLED, 200, QUOTE, id="cancelled"),
        pytest.param(CANCELLED_AT_ONCE, 200, QUOTE, id="cancelled-at-once"),
        pytest.param(ANSWERED, 200, QUOTE, id="answered"),
        pytest.param(ANSWERED, 401, UNAUTHORIZED, id="answered-with-an-error"),
        pytest.param(DAEMON_THREAD, 200, QUOTE, id="daemon-thread"),
    ],
)
def test_exit_does_not_crash(script, status, body):
    with RestLoopbackServer(status, body, before_reply=delay_slow) as server:
        with ThreadPoolExecutor(4) as pool:
            results = list(pool.map(lambda _: run_child(script, server.url), range(RUNS)))
    for result in results:
        assert_clean(result)


@pytest.mark.timeout(60, method="thread")
def test_pending_call_stays_pending_after_the_exit_handler():
    """An ``atexit`` handler registered before the import runs after the SDK's.
    A call from before the exit is not completed there; a new one is. Does not
    depend on the timing of a crash."""
    released = threading.Event()

    def hold(path):
        if path.endswith("held"):
            released.wait(CHILD_TIMEOUT_S)
        elif path.endswith("release"):
            released.set()

    script = (
        textwrap.dedent("""
            import atexit
            def registered_before_import():
                client.stock.intraday.quote("release")
                loop.run_until_complete(asyncio.wait(calls, timeout=0.5))
                print("done", [call.done() for call in calls], flush=True)
                [new] = loop.run_until_complete(first_of("fast"))
                print("new", new.result()["symbol"], flush=True)
            atexit.register(registered_before_import)
        """)
        + CLIENT
        + textwrap.dedent("""
            loop = asyncio.new_event_loop()
            calls = loop.run_until_complete(first_of("fast", "held"))
        """)
    )
    with RestLoopbackServer(200, QUOTE, before_reply=hold) as server:
        result = run_child(script, server.url)
    assert_clean(result)
    assert result[1].splitlines() == ["done [True, False]", "new 2330"]
