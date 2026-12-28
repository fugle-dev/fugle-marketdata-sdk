"""The program exits cleanly while a connection is still delivering (#395).

The SDK's own threads used to enter Python while the interpreter was being
finalized, which crashed the process now and then. Each test runs scripts in
child processes against a loopback server. The crash tests repeat theirs, as a
crash is a matter of timing; the others look at what still runs once the SDK's
``atexit`` handler has, and do not depend on it.
"""
import os
import signal
import sys
import textwrap
import threading
import time
from concurrent.futures import ThreadPoolExecutor

import pytest

from tests import exit_child
from tests.exit_child import BUSY_LOOP, CHILD_TIMEOUT_S, STUCK_AT_EXIT, assert_clean
from tests.ws_loopback import InProcessLoopbackServer, LoopbackServer

RUNS = 20

NO_SIGINT_ON_WINDOWS = pytest.mark.skipif(sys.platform == "win32", reason="no SIGINT to a child")

PRELUDE = textwrap.dedent("""
    import asyncio, atexit, signal, sys, threading, time
    # The tests may run where SIGINT is ignored, which a child inherits.
    signal.signal(signal.SIGINT, signal.default_int_handler)
    count = 0
    def on_message(msg):
        global count
        count += 1
    def wait_for_messages():
        end = time.monotonic() + 15
        while not count and time.monotonic() < end:
            time.sleep(0.01)
        assert count
    SUBSCRIPTION = {"channel": "trades", "symbol": "2330"}
""")

CONNECT = textwrap.dedent("""
    from fugle_marketdata import WebSocketClient
    ws = WebSocketClient(api_key="k", base_url=sys.argv[1]).stock
    ws.on("message", on_message)
    async def connect():
        await ws.connect_async()
        await ws.subscribe_async(SUBSCRIPTION)
""")

# Held in a global, never disconnected.
ASYNC_HELD = CONNECT + textwrap.dedent("""
    asyncio.run(connect())
    wait_for_messages()
""")

SYNC_CTRL_C = CONNECT + textwrap.dedent("""
    ws.connect()
    ws.subscribe(SUBSCRIPTION)
    wait_for_messages()
    print("up", flush=True)
""")

# Awaitables still pending when the loop, and then the program, ends.
PENDING_AWAITABLES = textwrap.dedent("""
    from fugle_marketdata import WebSocketClient
    clients = [WebSocketClient(api_key="k", base_url=sys.argv[1]).stock for _ in range(4)]
    async def main():
        for ws in clients:
            await ws.connect_async()
        for ws in clients:
            for _ in range(4):
                asyncio.ensure_future(ws.measure_latency_async())
        await asyncio.sleep(0)
        if DROP:
            del ws
            clients.clear()
    asyncio.run(main())
""")

# `__anext__` waits still pending on a loop that is neither running nor closed,
# with the messages they wait for arriving as the program ends.
PENDING_ANEXT = textwrap.dedent("""
    from fugle_marketdata import WebSocketClient
    clients = [WebSocketClient(api_key="k", base_url=sys.argv[1]).stock for _ in range(4)]
    waits = []
    async def main():
        for ws in clients:
            await ws.connect_async()
            waits.extend(asyncio.ensure_future(ws.messages().__anext__()) for _ in range(8))
        await asyncio.sleep(0)
        for ws in clients:
            await ws.subscribe_async(SUBSCRIPTION)
    loop = asyncio.new_event_loop()
    loop.run_until_complete(main())
""")

# In an `atexit` handler that runs after the SDK's, and with it the program,
# ends as soon as what it awaits is done (#397).
IN_EXIT_HANDLER = textwrap.dedent("""
    def registered_before_import():
        asyncio.run(at_exit())
        print("handler done", flush=True)
    atexit.register(registered_before_import)
    from fugle_marketdata import WebSocketClient
    clients = [WebSocketClient(api_key="k", base_url=sys.argv[1]).stock for _ in range(4)]
    async def connect():
        await asyncio.gather(*(ws.connect_async() for ws in clients))
    asyncio.run(connect())
""")

DISCONNECT_IN_EXIT_HANDLER = IN_EXIT_HANDLER + textwrap.dedent("""
    async def at_exit():
        await asyncio.gather(*(ws.disconnect_async() for ws in clients))
""")

ANEXT_IN_EXIT_HANDLER = IN_EXIT_HANDLER + textwrap.dedent("""
    async def at_exit():
        waits = [asyncio.ensure_future(ws.messages().__anext__()) for ws in clients]
        await asyncio.gather(*(ws.subscribe_async(SUBSCRIPTION) for ws in clients))
        await asyncio.gather(*waits)
""")


@pytest.fixture(scope="module")
def server():
    with LoopbackServer(flood=True) as srv:
        yield srv


def run_child(script, url, ctrl_c=False):
    return exit_child.run_child(PRELUDE + script, url, ctrl_c)


@pytest.mark.timeout(180, method="thread")
@pytest.mark.parametrize(
    "script, ctrl_c",
    [
        pytest.param(ASYNC_HELD, False, id="async-held"),
        pytest.param(
            SYNC_CTRL_C,
            True,
            id="sync-ctrl-c",
            marks=NO_SIGINT_ON_WINDOWS,
        ),
        pytest.param("DROP = False" + PENDING_AWAITABLES, False, id="pending-awaitables"),
        pytest.param("DROP = True" + PENDING_AWAITABLES, False, id="pending-awaitables-client-dropped"),
        pytest.param(PENDING_ANEXT, False, id="pending-anext"),
        pytest.param(DISCONNECT_IN_EXIT_HANDLER, False, id="disconnect-in-atexit"),
        pytest.param(ANEXT_IN_EXIT_HANDLER, False, id="anext-in-atexit"),
    ],
)
def test_exit_does_not_crash(server, script, ctrl_c):
    with ThreadPoolExecutor(4) as pool:
        results = list(pool.map(lambda _: run_child(script, server.url, ctrl_c), range(RUNS)))
    # Ctrl+C that arrives before the main module has ended is an uncaught
    # KeyboardInterrupt, on which Python ends itself with SIGINT.
    allowed = (0, -signal.SIGINT) if ctrl_c else (0,)
    for result in results:
        assert_clean(result, allowed)
        if script.startswith(IN_EXIT_HANDLER):
            assert result[1] == "handler done\n"


@pytest.mark.timeout(60, method="thread")
def test_callbacks_stop_at_the_sdk_exit_handler(server):
    """An ``atexit`` handler registered after the import runs before the SDK's
    and still gets callbacks; one registered before it gets none, but can
    disconnect, its new awaitable being resolved."""
    script = (
        textwrap.dedent("""
            def delivered():
                before = count
                time.sleep(0.3)
                return count > before
            async def disconnect():
                await ws.disconnect_async()
            def registered_before_import():
                print("before-import", delivered(), flush=True)
                asyncio.run(disconnect())
                print("disconnected", ws.is_closed(), flush=True)
            atexit.register(registered_before_import)
        """)
        + ASYNC_HELD
        + textwrap.dedent("""
            atexit.register(lambda: print("after-import", delivered(), flush=True))
        """)
    )
    result = run_child(script, server.url)
    assert_clean(result)
    assert result[1].splitlines() == [
        "after-import True",
        "before-import False",
        "disconnected True",
    ]


SLOW_CALLBACK = CONNECT + textwrap.dedent("""
    def slow(msg):
        global count
        count += 1
        if count == 1:
            time.sleep(SLEEP)
            print("callback done", flush=True)
    ws.off("message")
    ws.on("message", slow)
    asyncio.run(connect())
    wait_for_messages()
""")


@pytest.mark.timeout(60, method="thread")
def test_exit_waits_for_a_running_callback(server):
    result = run_child("SLEEP = 0.4" + SLOW_CALLBACK, server.url)
    assert_clean(result)
    assert "callback done" in result[1]


@pytest.mark.timeout(60, method="thread")
def test_exit_does_not_wait_forever_for_a_callback(server):
    started = time.monotonic()
    result = run_child("SLEEP = 25" + SLOW_CALLBACK, server.url)
    assert_clean(result)
    assert "callback done" not in result[1]
    assert time.monotonic() - started < 20


@pytest.mark.timeout(60, method="thread")
def test_stuck_callback_does_not_hold_up_an_exit_handler(server):
    """The exit has given up on the callback by then. What an ``atexit``
    handler awaits must not wait for it again, let alone once per call (#397)."""
    script = (
        textwrap.dedent("""
            def registered_before_import():
                async def subscribe():
                    await asyncio.gather(*(ws.subscribe_async(SUBSCRIPTION) for _ in range(20)))
                started = time.monotonic()
                asyncio.run(subscribe())
                print("within limit", time.monotonic() - started < 0.9, flush=True)
            atexit.register(registered_before_import)
            SLEEP = 25
        """)
        + SLOW_CALLBACK
    )
    started = time.monotonic()
    result = run_child(script, server.url)
    assert_clean(result)
    assert result[1].splitlines() == ["within limit True"]
    assert time.monotonic() - started < 15


MESSAGES_ON_BUSY_LOOP = BUSY_LOOP + textwrap.dedent("""
    from fugle_marketdata import WebSocketClient
    ws = WebSocketClient(api_key="k", base_url=sys.argv[1]).stock
    waiting = threading.Event()
    async def main():
        global busy_in
        await ws.connect_async()
        messages = ws.messages()
        if WHERE == "create_future":
            busy_in = WHERE
        waiting.set()
        async for _ in messages:
            pass
    threading.Thread(target=work, daemon=True).start()
    if WHERE == "call_soon":
        assert waiting.wait(15)
        time.sleep(0.2)  # until the loop has nothing else to call
        busy_in = WHERE
        ws.subscribe(SUBSCRIPTION)  # answered with a message
    assert inside.wait(15)
""")


@pytest.mark.timeout(120, method="thread")
@pytest.mark.parametrize("where", ["create_future", "call_soon"])
def test_exit_waits_for_a_daemon_thread_in_python_code_messages_called(server, where):
    """See ``BUSY_LOOP``: a wait is started, or gets its message."""
    script = f"WHERE = {where!r}" + MESSAGES_ON_BUSY_LOOP
    with ThreadPoolExecutor(4) as pool:
        results = list(pool.map(lambda _: run_child(script, server.url), range(RUNS)))
    for result in results:
        assert_clean(result)


ON_IN_DAEMON_THREAD = BUSY_LOOP + textwrap.dedent("""
    import inspect
    from fugle_marketdata import WebSocketClient
    ws = WebSocketClient(api_key="k", base_url=sys.argv[1]).stock
    def busy(callback):
        be_busy()
        return False
    inspect.iscoroutinefunction = busy
    threading.Thread(target=lambda: ws.on("message", on_message), daemon=True).start()
    assert inside.wait(15)
""")

# `connect()` starts a thread that keeps the program running.
CONNECT_IN_DAEMON_THREAD = BUSY_LOOP + textwrap.dedent("""
    from fugle_marketdata import WebSocketClient
    ws = WebSocketClient(api_key="k", base_url=sys.argv[1]).stock
    start = threading.Thread.start
    def busy_start(thread):
        if "keepalive" in thread.name:
            be_busy()
            return  # not started, or the program would go on
        start(thread)
    threading.Thread.start = busy_start
    threading.Thread(target=ws.connect, daemon=True).start()
    assert inside.wait(15)
""")


@pytest.mark.timeout(120, method="thread")
@pytest.mark.parametrize(
    "script",
    [
        pytest.param(ON_IN_DAEMON_THREAD, id="on"),
        pytest.param(CONNECT_IN_DAEMON_THREAD, id="connect"),
    ],
)
def test_exit_waits_for_a_daemon_thread_in_python_code_a_method_called(server, script):
    with ThreadPoolExecutor(4) as pool:
        results = list(pool.map(lambda _: run_child(script, server.url), range(RUNS)))
    for result in results:
        assert_clean(result)


CALL_AFTER_THE_EXIT_HANDLER = STUCK_AT_EXIT + textwrap.dedent("""
    import warnings
    from fugle_marketdata import WebSocketClient
    ready = threading.Event()
    class Loop(asyncio.SelectorEventLoop):
        def create_future(self):
            if exited.is_set():
                stuck()
            return super().create_future()
    class Callback:
        def __call__(self, message):
            pass
        def __del__(self):
            stuck()
    async def main():
        ws = WebSocketClient(api_key="k", base_url=sys.argv[1]).stock
        if CALL == "last reference":
            # Freeing the client, which only the coroutine holds, frees this.
            ws.on("message", Callback())
            coroutine = ws.disconnect_async()
            del ws
            call = lambda: coroutine
        elif CALL == "freed":
            ws.on("message", Callback())
            async def call():
                nonlocal ws
                del ws
                stuck()
        else:
            await ws.connect_async()
            messages = ws.messages()
            await messages.__anext__()
        if CALL == "bound":
            call = messages.__anext__  # looked up before the exit
        elif CALL == "async for":
            async def call():
                async for _ in messages:
                    pass
        elif CALL == "subscribe_async":
            call = lambda: ws.subscribe_async("trades", "2330")
        elif CALL == "unclosed":
            warnings.simplefilter("always")
            warnings.showwarning = stuck
            async def call():
                nonlocal ws
                del ws
                stuck()
        ready.set()
        exited.wait()
        await call()
    def work():
        loop = Loop()
        asyncio.set_event_loop(loop)
        loop.run_until_complete(main())
    threading.Thread(target=work, daemon=True).start()
    assert ready.wait(15)
""")


@pytest.mark.timeout(120, method="thread")
@pytest.mark.parametrize("call", ["async for", "bound", "subscribe_async", "last reference", "freed", "unclosed"])
def test_exit_ends_a_daemon_thread_whose_call_came_after_the_exit_handler(server, call):
    """See ``STUCK_AT_EXIT``: none of the SDK's frames may be on its stack (#563).
    ``subscribe_async`` never had one there; the others crashed on Python 3.12."""
    script = f"CALL = {call!r}" + CALL_AFTER_THE_EXIT_HANDLER
    with ThreadPoolExecutor(4) as pool:
        results = list(pool.map(lambda _: exit_child.run_child(script, server.url), range(RUNS)))
    for result in results:
        assert_clean(result)
        assert result[1] == "inside True\ntorn down"


@pytest.mark.timeout(60, method="thread")
def test_unclosed_client_let_go_of_in_an_exit_handler_is_warned_about(server):
    """Only a daemon thread does not get the warning then."""
    script = (
        textwrap.dedent("""
            import warnings
            def registered_before_import():
                global ws
                with warnings.catch_warnings(record=True) as caught:
                    warnings.simplefilter("always")
                    ws = None
                print([w.category.__name__ for w in caught], flush=True)
            atexit.register(registered_before_import)
        """)
        + ASYNC_HELD
    )
    result = run_child(script, server.url)
    assert_clean(result)
    assert result[1] == "['ResourceWarning']\n"


@pytest.mark.skipif(not hasattr(os, "fork"), reason="no fork on Windows")
@pytest.mark.timeout(60, method="thread")
def test_child_forked_in_python_code_a_method_called_does_not_wait_at_exit(server):
    script = textwrap.dedent("""
        import inspect, os
        from fugle_marketdata import WebSocketClient
        def fork(callback):
            global child
            child = os.fork()
            if child == 0:
                raise SystemExit(0)
            return False
        inspect.iscoroutinefunction = fork
        started = time.monotonic()
        WebSocketClient(api_key="k", base_url=sys.argv[1]).stock.on("message", on_message)
        _, status = os.waitpid(child, 0)
        print(status, time.monotonic() - started < 0.9, flush=True)
    """)
    result = run_child(script, server.url)
    assert result[:2] == (0, "0 True\n"), result[2]


@pytest.mark.timeout(60, method="thread")
def test_wait_of_a_daemon_thread_stays_pending_after_the_exit_handler():
    """One from before the exit, with its message arriving after; and a new one
    is a future too, not a coroutine."""
    script = textwrap.dedent("""
        def registered_before_import():
            async def subscribe():
                await ws.subscribe_async(SUBSCRIPTION)
            asyncio.run(subscribe())  # answered with a message
            time.sleep(0.3)
            exited.set()
            assert checked.wait(15)
            print("done", old.done(), new.done(), asyncio.isfuture(new), flush=True)
        atexit.register(registered_before_import)

        from fugle_marketdata import WebSocketClient
        ws = WebSocketClient(api_key="k", base_url=sys.argv[1]).stock
        waiting, exited, checked = threading.Event(), threading.Event(), threading.Event()
        def daemon():
            async def main():
                global old, new
                await ws.connect_async()
                messages = ws.messages()
                async for message in messages:
                    if message["event"] == "authenticated":
                        break  # the last one before the subscription
                old = messages.__anext__()
                waiting.set()
                while not exited.is_set():
                    await asyncio.sleep(0.01)
                new = messages.__anext__()
                await asyncio.sleep(0.1)
                checked.set()
                await asyncio.sleep(60)
            asyncio.run(main())
        threading.Thread(target=daemon, daemon=True).start()
        assert waiting.wait(15)
    """)
    with InProcessLoopbackServer() as server:
        result = run_child(script, server.url)
    assert_clean(result)
    assert result[1] == "done False False True\n"


@pytest.mark.timeout(60, method="thread")
def test_daemon_thread_gets_no_messages_after_the_exit_handler():
    """A daemon thread goes on running its event loop while the program exits.
    A ``messages()`` wait it starts by then must not be resolved: nothing holds
    the interpreter back for it."""
    script = textwrap.dedent("""
        waits = 0
        def registered_before_import():
            # The daemon thread's next wait comes after the SDK's handler.
            end = time.monotonic() + 15
            while not waits and time.monotonic() < end:
                time.sleep(0.01)
            async def subscribe():
                await ws.subscribe_async(SUBSCRIPTION)
            asyncio.run(subscribe())  # answered with a message
            time.sleep(0.3)
            print("waits", waits, "messages", count, flush=True)
        atexit.register(registered_before_import)

        from fugle_marketdata import WebSocketClient
        ws = WebSocketClient(api_key="k", base_url=sys.argv[1]).stock
        exiting = threading.Event()
        def daemon():
            async def consume():
                global waits
                await ws.connect_async()
                await ws.subscribe_async(SUBSCRIPTION)
                async for msg in ws.messages():
                    if msg["event"] != "data":
                        continue
                    on_message(msg)
                    exiting.wait()
                    time.sleep(0.3)  # until the SDK's handler has run
                    waits += 1
            asyncio.run(consume())
        threading.Thread(target=daemon, daemon=True).start()
        wait_for_messages()
        atexit.register(exiting.set)
    """)
    with InProcessLoopbackServer() as server:
        result = run_child(script, server.url)
    assert_clean(result)
    assert result[1].splitlines() == ["waits 1 messages 1"]


@NO_SIGINT_ON_WINDOWS
@pytest.mark.timeout(60, method="thread")
def test_keepalive_thread_stays_parked_after_the_exit_handler():
    """Ctrl+C leaves the thread that kept the program running (#383) behind. A
    connection ending later must not wake it into the interpreter."""
    script = (
        textwrap.dedent("""
            def registered_before_import():
                ws.disconnect()
                time.sleep(0.3)
                alive = [t.name for t in threading.enumerate() if "keepalive" in t.name]
                print(ws.is_closed(), alive, flush=True)
            atexit.register(registered_before_import)
        """)
        + SYNC_CTRL_C
    )
    with InProcessLoopbackServer() as server:
        result = run_child(script, server.url, ctrl_c=True)
    assert_clean(result, (0, -signal.SIGINT))
    assert result[1].splitlines() == ["up", "True ['fugle_marketdata-stock-keepalive']"]


@pytest.mark.timeout(60, method="thread")
@pytest.mark.parametrize("call", ["subscribe", "disconnect"])
def test_callback_awaiting_the_sdk_finishes_during_exit(call):
    """A callback may run an SDK awaitable to completion with
    ``asyncio.run()`` (#280). It still completes while the program exits,
    instead of holding the exit up to its 1 s limit."""
    script = (
        textwrap.dedent("""
            def registered_before_import():
                print("within limit", time.monotonic() - exit_started < 0.9, flush=True)
            atexit.register(registered_before_import)
        """)
        + CONNECT
        + textwrap.dedent("""
            async def subscribe():
                # Many, so that some are pending as the SDK's handler runs.
                end = time.monotonic() + 0.2
                while time.monotonic() < end:
                    await asyncio.gather(*(ws.subscribe_async(SUBSCRIPTION) for _ in range(8)))
            async def disconnect():
                await ws.disconnect_async()  # the test holds it for 0.2 s
            def in_callback(msg):
                global count
                if msg["event"] != "data" or count:
                    return
                count = 1
                asyncio.run(CALL())
                print("callback done", flush=True)
            ws.off("message")
            ws.on("message", in_callback)
            asyncio.run(connect())
            wait_for_messages()
            def started():
                global exit_started
                exit_started = time.monotonic()
            atexit.register(started)
        """).replace("CALL", call)
    )
    with InProcessLoopbackServer() as server:

        def release():
            if server.wait_close_held(CHILD_TIMEOUT_S):
                time.sleep(0.2)
            server.release_close()

        if call == "disconnect":
            server.hold_next_close()
            threading.Thread(target=release, daemon=True).start()
        result = run_child(script, server.url)
    assert_clean(result)
    assert result[1].splitlines() == ["callback done", "within limit True"]
