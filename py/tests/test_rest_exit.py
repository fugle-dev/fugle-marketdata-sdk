"""The program exits cleanly with REST ``*_async()`` calls still pending (#397).

Completing or cancelling one used to enter Python from an SDK thread while the
interpreter was being finalized. See ``test_websocket_exit.py`` for the same on
WebSocket (#395).
"""
import os
import random
import textwrap
import threading
import time
from concurrent.futures import ThreadPoolExecutor

import pytest

from tests.exit_child import BUSY_LOOP, CHILD_TIMEOUT_S, assert_clean, run_child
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

# In an `atexit` handler that runs after the SDK's, and with it the program,
# ends as soon as its calls are done.
IN_EXIT_HANDLER = textwrap.dedent("""
    import atexit
    def registered_before_import():
        asyncio.run(main())
        print("handler done", flush=True)
    atexit.register(registered_before_import)
""") + CLIENT

AWAITED_IN_EXIT_HANDLER = IN_EXIT_HANDLER + textwrap.dedent("""
    async def main():
        await asyncio.gather(*(quote("fast") for _ in range(4)))
""")

TIMED_OUT_IN_EXIT_HANDLER = IN_EXIT_HANDLER + textwrap.dedent("""
    async def main():
        calls = asyncio.gather(*(quote("stuck") for _ in range(4)))
        try:
            await asyncio.wait_for(calls, 0.02)
        except asyncio.TimeoutError:
            pass
""")


def delay_slow(path):
    if path.endswith("slow"):
        time.sleep(random.uniform(0.002, 0.06))
    elif path.endswith("stuck"):
        time.sleep(0.5)


@pytest.mark.timeout(180, method="thread")
@pytest.mark.parametrize(
    "script, status, body",
    [
        pytest.param(CANCELLED, 200, QUOTE, id="cancelled"),
        pytest.param(CANCELLED_AT_ONCE, 200, QUOTE, id="cancelled-at-once"),
        pytest.param(ANSWERED, 200, QUOTE, id="answered"),
        pytest.param(ANSWERED, 401, UNAUTHORIZED, id="answered-with-an-error"),
        pytest.param(DAEMON_THREAD, 200, QUOTE, id="daemon-thread"),
        pytest.param(AWAITED_IN_EXIT_HANDLER, 200, QUOTE, id="awaited-in-atexit"),
        pytest.param(TIMED_OUT_IN_EXIT_HANDLER, 200, QUOTE, id="timed-out-in-atexit"),
    ],
)
def test_exit_does_not_crash(script, status, body):
    with RestLoopbackServer(status, body, before_reply=delay_slow) as server:
        with ThreadPoolExecutor(4) as pool:
            results = list(pool.map(lambda _: run_child(script, server.url), range(RUNS)))
    for result in results:
        assert_clean(result)
        if script.startswith(IN_EXIT_HANDLER):
            assert result[1] == "handler done\n"


@pytest.mark.timeout(60, method="thread")
def test_pending_call_stays_pending_after_the_exit_handler():
    """An ``atexit`` handler registered before the import runs after the SDK's.
    A call from before the exit is not completed there; a new one is. Does not
    depend on the timing of a crash."""
    released = threading.Event()
    answered = threading.Event()

    def before_reply(path):
        if path.endswith("held"):
            released.wait(CHILD_TIMEOUT_S)
        elif path.endswith("release"):
            # Returns to the child only once the held call has its answer, so
            # that a slow server is not what keeps that call pending.
            released.set()
            answered.wait(CHILD_TIMEOUT_S)

    def after_reply(path):
        if path.endswith("held"):
            answered.set()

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
    with RestLoopbackServer(200, QUOTE, before_reply=before_reply, after_reply=after_reply) as server:
        result = run_child(script, server.url)
    assert answered.is_set()
    assert_clean(result)
    assert result[1].splitlines() == ["done [True, False]", "new 2330"]


# The call is started.
BUSY_IN_CREATE_FUTURE = BUSY_LOOP + textwrap.dedent("""
    async def main():
        global busy_in
        from fugle_marketdata import RestClient
        client = RestClient(api_key="k", base_url=sys.argv[1])
        busy_in = "create_future"
        await client.stock.intraday.quote_async("2330")
    run_until_inside()
""")

# The call is resolved, which has the loop call whoever awaits it.
BUSY_IN_CALL_SOON = BUSY_LOOP + textwrap.dedent("""
    async def main():
        global busy_in
        from fugle_marketdata import RestClient
        client = RestClient(api_key="k", base_url=sys.argv[1])
        call = asyncio.ensure_future(client.stock.intraday.quote_async("slow"))
        await asyncio.sleep(0)
        await asyncio.sleep(0)
        busy_in = "call_soon"
        await call
    run_until_inside()
""")

# The blocking call asks `threading` whether it is on the main thread.
BUSY_IN_BLOCKING_CALL = BUSY_LOOP + textwrap.dedent("""
    from fugle_marketdata import RestClient
    main_thread = threading.main_thread
    def busy_main_thread():
        if threading.current_thread().name == "work":
            be_busy()
        return main_thread()
    threading.main_thread = busy_main_thread
    client = RestClient(api_key="k", base_url=sys.argv[1])
    threading.Thread(target=lambda: client.stock.intraday.quote("2330"), name="work", daemon=True).start()
    assert inside.wait(15)
""")


@pytest.mark.timeout(120, method="thread")
@pytest.mark.parametrize(
    "script",
    [
        pytest.param(BUSY_IN_CREATE_FUTURE, id="starting-a-call"),
        pytest.param(BUSY_IN_CALL_SOON, id="resolving-a-call"),
        pytest.param(BUSY_IN_BLOCKING_CALL, id="blocking-call"),
    ],
)
def test_exit_waits_for_a_daemon_thread_in_python_code_the_sdk_called(script):
    with RestLoopbackServer(200, QUOTE, before_reply=delay_slow) as server:
        with ThreadPoolExecutor(4) as pool:
            results = list(pool.map(lambda _: run_child(script, server.url), range(RUNS)))
    for result in results:
        assert_clean(result)


@pytest.mark.timeout(60, method="thread")
def test_new_call_in_a_daemon_thread_stays_pending_after_the_exit_handler():
    """It is not sent either, and the thread's event loop goes on."""
    script = textwrap.dedent("""
        import atexit, time
        def registered_before_import():
            exited.set()
            assert waited.wait(15)
            print("done", call.done(), flush=True)
        atexit.register(registered_before_import)

        import asyncio, sys, threading
        from fugle_marketdata import RestClient
        exited, waited, ready = threading.Event(), threading.Event(), threading.Event()
        async def main():
            global call
            client = RestClient(api_key="k", base_url=sys.argv[1])
            ready.set()
            while not exited.is_set():
                await asyncio.sleep(0.01)
            call = asyncio.ensure_future(client.stock.intraday.quote_async("late"))
            await asyncio.sleep(0.3)
            waited.set()
            await asyncio.sleep(60)
        threading.Thread(target=lambda: asyncio.run(main()), daemon=True).start()
        assert ready.wait(15)
    """)
    paths = []
    with RestLoopbackServer(200, QUOTE, before_reply=paths.append) as server:
        result = run_child(script, server.url)
    assert_clean(result)
    assert result[1] == "done False\n"
    assert paths == []


@pytest.mark.skipif(not hasattr(os, "fork"), reason="no fork on Windows")
@pytest.mark.timeout(60, method="thread")
def test_child_forked_inside_a_call_does_not_wait_at_exit():
    script = textwrap.dedent("""
        import asyncio, os, sys, time
        from fugle_marketdata import RestClient
        child = None
        class Loop(asyncio.SelectorEventLoop):
            def create_future(self):
                global child
                if child is None and calling:
                    child = os.fork()
                    if child == 0:
                        self.stop()  # 3.14 goes on running it otherwise
                        raise SystemExit(0)
                return super().create_future()
        async def main():
            global calling
            calling = True
            await client.stock.intraday.quote_async("2330")
        calling = False
        client = RestClient(api_key="k", base_url=sys.argv[1])
        started = time.monotonic()
        loop = Loop()
        try:
            loop.run_until_complete(main())
        except (RuntimeError, SystemExit):
            sys.exit(0 if child == 0 else 1)
        _, status = os.waitpid(child, 0)
        print(status, time.monotonic() - started < 0.9, flush=True)
    """)
    with RestLoopbackServer(200, QUOTE) as server:
        result = run_child(script, server.url)
    assert result[:2] == (0, "0 True\n"), result[2]
