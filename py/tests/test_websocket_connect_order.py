"""``connect()`` returns after ``authenticated`` has been handled (#415).

2.x ran the ``authenticated`` listeners, and gave the message to ``message``,
before ``connect()`` returned, so code on the next line could use what they set
up. The rest checks that waiting for them never leaves ``connect()`` stuck.
"""
import asyncio
import json
import threading
import time

import pytest

from fugle_marketdata import AuthError, MarketDataError, ReconnectConfig, WebSocketClient
from tests.ws_loopback import (
    OP_TEXT,
    PANIC_ENV,
    TIMEOUT_S,
    InProcessLoopbackServer,
    disconnect_quietly,
    is_debug_build,
    product_ws,
    to_thread,
)

PRODUCTS = [pytest.param("stock", id="stock"), pytest.param("futopt", id="futopt")]

hard_timeout = pytest.mark.timeout(60, method="thread")

# Long enough that a `connect()` not waiting would return first.
SLOW_S = 0.05


@pytest.fixture
def server():
    with InProcessLoopbackServer() as srv:
        yield srv


def slow(record, name, then=None):
    def callback(*args):
        time.sleep(SLOW_S)
        if then is not None:
            then()
        record.append(name)

    return callback


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_returns_after_authenticated_callbacks_and_message(server, product):
    for _ in range(5):
        ws = product_ws(server.url, product)
        done = []
        ws.on("authenticated", slow(done, "authenticated"))
        ws.on("authenticated", slow(done, "authenticated-2"))
        ws.on("raw_message", slow(done, "raw_message"))
        ws.on("message", lambda msg: done.append(msg["event"]))
        ws.connect()
        assert done == ["authenticated", "authenticated-2", "raw_message", "authenticated"]
        ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_returns_after_a_message_callback_alone(server, product):
    ws = product_ws(server.url, product)
    got = []

    def message(text):
        time.sleep(SLOW_S)
        got.append(json.loads(text)["event"])

    ws.on("raw_message", message)
    ws.connect()
    assert got == ["authenticated"]
    ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_returns_without_callbacks_or_a_reader(server, product):
    ws = product_ws(server.url, product)
    ws.connect()
    # The message waits for `messages()`.
    assert next(iter(ws.messages()))["event"] == "authenticated"
    ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_returns_when_the_callback_raises(server, product):
    ws = product_ws(server.url, product)
    errors = []

    def broken(frame):
        raise ValueError("broken")

    ws.on("authenticated", broken)
    ws.on("error", errors.append)
    ws.connect()
    assert len(errors) == 1
    ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_in_the_callback(server, product):
    ws = product_ws(server.url, product)
    done = []

    def stop(frame):
        ws.disconnect()
        time.sleep(SLOW_S)
        done.append("stopped")

    ws.on("authenticated", stop)
    ws.connect()
    assert done == ["stopped"]
    assert ws.is_closed() is True


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_and_connect_in_the_callback(server, product):
    # The inner `connect()` runs on the first reader and waits for the second.
    ws = product_ws(server.url, product)
    done = []

    def again(frame):
        first = not done
        done.append("authenticated")
        if first:
            ws.disconnect()
            ws.connect()
            done.append("reconnected")

    ws.on("authenticated", again)
    ws.connect()
    assert done == ["authenticated", "authenticated", "reconnected"]
    ws.disconnect()


@pytest.fixture
def slow_release(monkeypatch):
    """Hold every ``connect()`` once the callbacks may run."""
    if not is_debug_build():
        pytest.skip("release build: no ws_slow_release")
    monkeypatch.setenv(PANIC_ENV, "ws_slow_release")


def reconnect_once(ws, done):
    """In the first ``authenticated`` callback, disconnect and connect again."""

    def again(frame):
        if done:
            return
        done.append("called")
        try:
            ws.disconnect()
            ws.connect()
            done.append("reconnected")
        except MarketDataError as e:
            done.append(e)

    ws.on("authenticated", again)


# The outer connect used to refuse the inner one as `Already connected` until
# it had returned from storing its connection (#452).
@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_and_connect_in_the_callback_at_once(server, slow_release, product):
    ws = product_ws(server.url, product)
    done = []
    reconnect_once(ws, done)
    ws.connect()
    assert done == ["called", "reconnected"]
    assert ws.is_connected() is True
    ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
async def test_disconnect_and_connect_in_the_callback_of_connect_async(server, slow_release, product):
    ws = product_ws(server.url, product)
    done = []
    reconnect_once(ws, done)
    await ws.connect_async()
    deadline = time.monotonic() + TIMEOUT_S
    while len(done) < 2 and time.monotonic() < deadline:
        await to_thread(time.sleep, 0.01)
    assert done == ["called", "reconnected"]
    assert ws.is_connected() is True
    await ws.disconnect_async()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
async def test_connect_async_returning_leaves_the_inner_connect_alone(slow_release, monkeypatch, product):
    # The outer connect returns while the one made in its callback is still
    # authenticating, and must not give that one up (#452).
    outer_returned = threading.Event()
    auths = []

    with InProcessLoopbackServer() as server:
        replies = server._server._replies

        def hold_the_second_auth(frame):
            if frame.get("event") == "auth":
                auths.append(frame)
                if len(auths) == 2:
                    outer_returned.wait(TIMEOUT_S)
                    time.sleep(SLOW_S)
            return replies(frame)

        monkeypatch.setattr(server._server, "_replies", hold_the_second_auth)
        ws = product_ws(server.url, product)
        done = []
        reconnect_once(ws, done)
        await ws.connect_async()
        outer_returned.set()
        deadline = time.monotonic() + TIMEOUT_S
        while len(done) < 2 and time.monotonic() < deadline:
            await to_thread(time.sleep, 0.01)
        assert done == ["called", "reconnected"]
        assert ws.is_connected() is True
        await ws.disconnect_async()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_connect_from_a_disconnect_callback(server, product):
    ws = product_ws(server.url, product)
    done = []
    finished = threading.Event()

    def reconnect(code, reason):
        ws.on("authenticated", slow(done, "authenticated"))
        ws.off("disconnect")
        ws.connect()
        done.append("returned")
        finished.set()

    ws.on("disconnect", reconnect)
    ws.connect()
    server.drop_connections()
    assert finished.wait(TIMEOUT_S)
    assert done == ["authenticated", "returned"]
    ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_from_another_thread_meanwhile(server, product):
    ws = product_ws(server.url, product)
    inside = threading.Event()
    done = []

    def held(frame):
        inside.set()
        time.sleep(0.2)
        done.append("authenticated")

    def close():
        assert inside.wait(TIMEOUT_S)
        ws.disconnect()
        done.append("disconnected")

    closer = threading.Thread(target=close, daemon=True)
    closer.start()
    ws.on("authenticated", held)
    ws.connect()
    assert "authenticated" in done
    closer.join(TIMEOUT_S)
    assert not closer.is_alive(), "disconnect() hung"
    assert ws.is_closed() is True


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_connection_lost_meanwhile(server, product):
    ws = product_ws(server.url, product)
    done = []
    ws.on("authenticated", slow(done, "authenticated", then=lambda: done or server.drop_connections()))
    ws.connect()
    assert done[0] == "authenticated"
    ws.disconnect()


def data(name):
    return {"event": "data", "data": {"name": name}, "channel": "trades"}


def name_of(message):
    return message["data"]["name"] if message["event"] == "data" else message["event"]


def around_authenticated(server, before=(), after=()):
    """Send data frames right before and after every ``authenticated``."""
    replies = server._server._replies

    def with_frames(frame):
        sent = replies(frame)
        if frame.get("event") == "auth":
            return [data(name) for name in before] + sent + [data(name) for name in after]
        return sent

    server._server._replies = with_frames


def send_data(server, name):
    for send in list(server._server._senders.values()):
        try:
            send(OP_TEXT, json.dumps(data(name)).encode())
        except OSError:
            pass  # the client has gone


def wait_until(done, what):
    deadline = time.monotonic() + TIMEOUT_S
    while not done():
        assert time.monotonic() < deadline, f"timed out waiting for {what}"
        time.sleep(0.005)


def start_connect(ws):
    """``ws.connect()`` on a thread; the list gets its error, or ``None``."""
    outcome = []

    def connect():
        try:
            ws.connect()
            outcome.append(None)
        except Exception as e:  # noqa: BLE001 - asserted by the caller
            outcome.append(e)

    thread = threading.Thread(target=connect, daemon=True)
    thread.start()
    return thread, outcome


def assert_returns(connecting):
    thread, outcome = connecting
    thread.join(TIMEOUT_S)
    assert not thread.is_alive(), "connect() did not return"
    assert outcome == [None]


# The server's `authenticated` message is dropped, for the one after it
# (`drop_oldest`) or for want of room behind the one before it (`drop_newest`):
# `connect()` returns all the same.
@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
@pytest.mark.parametrize(
    "overflow, frames",
    [
        pytest.param("drop_oldest", {"after": ["other"]}, id="drop_oldest"),
        pytest.param("drop_newest", {"before": ["other"]}, id="drop_newest"),
    ],
)
def test_message_dropped_by_a_full_buffer(server, product, overflow, frames):
    around_authenticated(server, **frames)
    ws = product_ws(server.url, product, message_buffer=1, message_overflow=overflow)
    got = []
    # Holds the reader back until the message is gone.
    ws.on("authenticated", lambda frame: wait_until(lambda: ws.messages_dropped_total() > 0, "the drop"))
    ws.on("message", lambda message: got.append(name_of(message)))
    try:
        assert_returns(start_connect(ws))
        wait_until(lambda: got, "the message kept")
        assert got == ["other"]
        assert ws.messages_dropped_total() == 1
    finally:
        disconnect_quietly(ws)


# As above, with more messages all the time and a slow callback, so the reader
# never finds the queue empty: what lets `connect()` return is the
# `messages_dropped` report.
@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
@pytest.mark.parametrize("overflow", ["drop_oldest", "drop_newest"])
def test_message_dropped_while_others_keep_coming(server, product, overflow):
    buffer = 5
    if overflow == "drop_newest":
        around_authenticated(server, before=[f"before-{i}" for i in range(buffer)])
    ws = product_ws(server.url, product, message_buffer=buffer, message_overflow=overflow)
    got = []
    stop = threading.Event()

    def message(message):
        time.sleep(0.02)
        got.append(name_of(message))

    def keep_sending():
        while not stop.is_set():
            send_data(server, "more")
            time.sleep(0.001)

    ws.on("authenticated", lambda frame: wait_until(lambda: ws.messages_dropped_total() > 1, "the drops"))
    ws.on("message", message)
    sender = threading.Thread(target=keep_sending, daemon=True)
    sender.start()
    try:
        assert_returns(start_connect(ws))
        handled = len(got)
        assert sender.is_alive()
        assert "authenticated" not in got
        # In time: not much more than was queued as the callback returned.
        assert handled <= 4 * buffer, f"connect() returned after {handled} messages"
        wait_until(lambda: len(got) > handled + buffer, "further messages")
    finally:
        stop.set()
        sender.join(TIMEOUT_S)
        disconnect_quietly(ws)


# `disconnect()` elsewhere, with `authenticated` handled and its message still
# to be delivered: `connect()` returns, after the message.
@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_elsewhere_before_the_message_is_delivered(server, product):
    ws = product_ws(server.url, product)
    inside = threading.Event()
    done = []

    def authenticated(frame):
        inside.set()
        # The other thread's `disconnect()` has taken the connection.
        wait_until(ws.is_closed, "the disconnect()")
        done.append("authenticated")

    ws.on("authenticated", authenticated)
    ws.on("message", slow(done, "message"))
    ws.on("disconnect", lambda code, reason: done.append("disconnect"))
    connecting = start_connect(ws)
    assert inside.wait(TIMEOUT_S)
    closer = threading.Thread(target=ws.disconnect, daemon=True)
    closer.start()
    assert_returns(connecting)
    assert done[:2] == ["authenticated", "message"]
    closer.join(TIMEOUT_S)
    assert not closer.is_alive(), "disconnect() hung"
    assert done == ["authenticated", "message", "disconnect"]


# The connection is over for good, and nobody has called `disconnect()`: the
# stream reader ends, and iterators with it.
@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
@pytest.mark.parametrize("ending", ["server_close", "reconnect_failed"])
def test_reader_ends_after_the_last_event(server, product, ending):
    reconnect = ReconnectConfig.disabled()
    if ending == "reconnect_failed":
        reconnect = ReconnectConfig(max_attempts=1, initial_delay_ms=100, max_delay_ms=100)
    ws = getattr(WebSocketClient(api_key="test-key", base_url=server.url, reconnect=reconnect), product)
    ws.connect()
    messages = ws.messages()
    read = []
    reading = threading.Thread(target=lambda: read.extend(name_of(m) for m in messages), daemon=True)
    reading.start()
    try:
        if ending == "server_close":
            server.close_connections(1000, "done")
        else:
            server.refuse_connections()
            server.drop_connections()
        reading.join(TIMEOUT_S)
        assert not reading.is_alive(), "the stream reader did not end"
        assert read == ["authenticated"]
        assert ws.is_closed() is True
    finally:
        disconnect_quietly(ws)


# Nothing waits for the message of a reconnect's `authenticated`: dropped, it
# holds up neither the messages after it nor `disconnect()`.
@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_message_of_a_reconnect_dropped(server, product):
    client = WebSocketClient(
        api_key="test-key",
        base_url=server.url,
        reconnect=ReconnectConfig(max_attempts=3, initial_delay_ms=100, max_delay_ms=100),
        message_buffer=1,
        message_overflow="drop_oldest",
    )
    ws = getattr(client, product)
    done = []

    def authenticated(frame):
        done.append("authenticated")
        if done.count("authenticated") == 2:
            wait_until(lambda: ws.messages_dropped_total() > 0, "the drop")

    ws.on("authenticated", authenticated)
    ws.on("message", lambda message: done.append(f"message:{name_of(message)}"))
    ws.on("disconnect", lambda code, reason: done.append("disconnect"))
    ws.on("messages_dropped", lambda dropped, total: done.append(f"dropped:{dropped}"))
    try:
        ws.connect()
        around_authenticated(server, after=["first"])
        server.drop_connections()
        wait_until(lambda: "message:first" in done, "the first message")
        send_data(server, "second")
        wait_until(lambda: "message:second" in done, "the second message")
        assert ws.messages_dropped_total() == 1
    finally:
        disconnect_quietly(ws)
    assert done == [
        "authenticated",
        "message:authenticated",
        "disconnect",
        "authenticated",
        "dropped:1",
        "message:first",
        "message:second",
        "disconnect",
    ]


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_failed_connect_still_raises(server, product):
    server.reject_auth()
    ws = product_ws(server.url, product)
    with pytest.raises(MarketDataError):
        ws.connect()


@pytest.fixture
def slow_settle(monkeypatch):
    """Hold every ``connect()`` for a while once core is done with it."""
    if not is_debug_build():
        pytest.skip("release build: no ws_slow_settle")
    monkeypatch.setenv(PANIC_ENV, "ws_slow_settle")


@pytest.fixture
def ignores_first_auth(server, monkeypatch):
    """The server leaves the first ``auth`` frame unanswered; the event is set
    once it has arrived."""
    arrived = threading.Event()
    replies = server._server._replies

    def ignore_first(frame):
        if frame.get("event") == "auth" and not arrived.is_set():
            arrived.set()
            return []
        return replies(frame)

    monkeypatch.setattr(server._server, "_replies", ignore_first)
    return arrived


# `disconnect()` has closed the connection an aborted connect was opening, so
# the next one is let in though the aborted one has yet to return (#461).
@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_connect_right_after_aborting_a_connect(server, slow_settle, ignores_first_auth, product):
    ws = product_ws(server.url, product)
    aborted = []

    def connect():
        try:
            ws.connect()
        except MarketDataError as e:
            aborted.append(e.args[1])

    first = threading.Thread(target=connect, daemon=True)
    first.start()
    assert ignores_first_auth.wait(TIMEOUT_S)
    ws.disconnect()
    ws.connect()
    first.join(TIMEOUT_S)
    assert not first.is_alive()
    assert aborted == [2010]
    # The aborted one, returning meanwhile, left the new connection alone.
    assert ws.is_connected() is True
    ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
async def test_connect_async_right_after_aborting_a_connect_async(
    server, slow_settle, ignores_first_auth, product
):
    ws = product_ws(server.url, product)
    first = asyncio.ensure_future(ws.connect_async())
    assert await to_thread(ignores_first_auth.wait, TIMEOUT_S)
    await ws.disconnect_async()
    await ws.connect_async()
    with pytest.raises(MarketDataError) as aborted:
        await first
    assert aborted.value.args[1] == 2010
    assert ws.is_connected() is True
    await ws.disconnect_async()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_abort_and_connect_in_the_connect_callback(server, slow_settle, product):
    ws = product_ws(server.url, product)
    done = []
    finished = threading.Event()

    def again():
        if done:
            return
        done.append("called")
        try:
            ws.disconnect()
            ws.connect()
            done.append("reconnected")
        except MarketDataError as e:
            done.append(e)
        finished.set()

    ws.on("connect", again)
    with pytest.raises(MarketDataError) as aborted:
        ws.connect()
    assert aborted.value.args[1] == 2010
    assert finished.wait(TIMEOUT_S)
    assert done == ["called", "reconnected"]
    assert ws.is_connected() is True
    ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_connect_in_the_disconnect_callback_of_an_aborted_connect(
    server, slow_settle, ignores_first_auth, product
):
    ws = product_ws(server.url, product)
    done = []
    finished = threading.Event()

    def again(*_):
        if done:
            return
        try:
            ws.connect()
            done.append("reconnected")
        except MarketDataError as e:
            done.append(e)
        finished.set()

    ws.on("disconnect", again)
    aborted = []

    def connect():
        try:
            ws.connect()
        except MarketDataError as e:
            aborted.append(e.args[1])

    first = threading.Thread(target=connect, daemon=True)
    first.start()
    assert ignores_first_auth.wait(TIMEOUT_S)
    ws.disconnect()
    assert finished.wait(TIMEOUT_S)
    first.join(TIMEOUT_S)
    assert aborted == [2010]
    assert done == ["reconnected"]
    assert ws.is_connected() is True
    ws.disconnect()


# The refused connect waits for this callback. Let in, each connect made in one
# would wait for the next, and the first would not return.
@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_connect_in_the_unauthenticated_callback_is_refused(server, monkeypatch, product):
    monkeypatch.setattr(server._server, "reject_auth", True)
    ws = product_ws(server.url, product)
    codes = []

    def again(*_):
        if len(codes) == 5:
            return
        # The refused connect has got to waiting for this callback by then.
        time.sleep(0.3)
        try:
            ws.connect()
        except MarketDataError as e:
            codes.append(e.args[1])

    ws.on("unauthenticated", again)
    with pytest.raises(MarketDataError):
        ws.connect()
    assert codes == [2011]
    assert ws.is_connected() is False


# How long a callback waits, for the failed `connect()` to have got to waiting
# for it.
FAILED_S = 0.5


# After `disconnect()` the next connect is let in, though the one that failed
# still waits for its callbacks (#480).
@hard_timeout
@pytest.mark.parametrize("wait", [0, FAILED_S], ids=["at-once", "later"])
@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_and_connect_in_the_unauthenticated_callback(server, product, wait):
    for _ in range(1 if wait else 20):
        server.reject_auth()
        ws = product_ws(server.url, product)
        done = []
        finished = threading.Event()

        def again(*_):
            server.reject_auth(False)
            time.sleep(wait)
            try:
                ws.disconnect()
                ws.connect()
                done.append("reconnected")
            except MarketDataError as e:
                done.append(e)
            finished.set()

        ws.on("unauthenticated", again)
        with pytest.raises(AuthError):
            ws.connect()
        assert finished.wait(TIMEOUT_S)
        assert done == ["reconnected"]
        assert ws.is_connected() is True
        ws.disconnect()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_and_connect_elsewhere_during_the_unauthenticated_callback(server, product):
    server.reject_auth()
    ws = product_ws(server.url, product)
    running, reconnected = threading.Event(), threading.Event()
    returned = []

    def callback(*_):
        running.set()
        # `disconnect()` does not wait for this callback, as before.
        returned.append(reconnected.wait(TIMEOUT_S))

    ws.on("unauthenticated", callback)
    raised = []

    def connect():
        try:
            ws.connect()
        except MarketDataError as e:
            raised.append(type(e))

    first = threading.Thread(target=connect, daemon=True)
    first.start()
    assert running.wait(TIMEOUT_S)
    time.sleep(FAILED_S)
    server.reject_auth(False)
    ws.disconnect()
    ws.connect()
    # Not waiting for the callback any longer.
    first.join(TIMEOUT_S / 2)
    assert not first.is_alive()
    assert raised == [AuthError]
    reconnected.set()
    assert ws.is_connected() is True
    ws.disconnect()
    assert returned == [True]


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
async def test_disconnect_and_connect_async_during_the_unauthenticated_callback(server, product):
    server.reject_auth()
    ws = product_ws(server.url, product)
    running, reconnected = threading.Event(), threading.Event()

    def callback(*_):
        running.set()
        reconnected.wait(TIMEOUT_S)

    ws.on("unauthenticated", callback)
    first = asyncio.ensure_future(ws.connect_async())
    assert await to_thread(running.wait, TIMEOUT_S)
    await asyncio.sleep(FAILED_S)
    with pytest.raises(MarketDataError) as refused:
        await ws.connect_async()
    assert refused.value.args[1] == 2011
    server.reject_auth(False)
    await ws.disconnect_async()
    await ws.connect_async()
    # Not waiting for the callback any longer.
    with pytest.raises(AuthError):
        await asyncio.wait_for(first, TIMEOUT_S / 2)
    reconnected.set()
    assert ws.is_connected() is True
    await ws.disconnect_async()


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_in_the_unauthenticated_callback(server, product):
    # With no connect to follow, the failed one waits for the callback, as ever.
    server.reject_auth()
    ws = product_ws(server.url, product)
    done = []

    def callback(*_):
        time.sleep(FAILED_S)
        ws.disconnect()
        time.sleep(FAILED_S)
        done.append("returned")

    ws.on("unauthenticated", callback)
    with pytest.raises(AuthError):
        ws.connect()
    assert done == ["returned"]
    ws.disconnect()


# The failed connect returns meanwhile, whose claim is not to outlast what a
# `disconnect()` finds.
@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_disconnect_and_connect_elsewhere_as_the_unauthenticated_callback_ends(server, product):
    ws = product_ws(server.url, product)
    ended = threading.Event()
    ws.on("unauthenticated", lambda *_: ended.set())
    failures = []

    def again():
        ended.wait(TIMEOUT_S)
        server.reject_auth(False)
        try:
            ws.disconnect()
            ws.connect()
        except MarketDataError as e:
            failures.append(e)

    for _ in range(100):
        ended.clear()
        server.reject_auth()
        other = threading.Thread(target=again, daemon=True)
        other.start()
        with pytest.raises(AuthError):
            ws.connect()
        other.join(TIMEOUT_S)
        assert not other.is_alive()
        ws.disconnect()
    assert failures == []


@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_reconnecting_in_every_unauthenticated_callback_does_not_pile_up(server, product):
    server.reject_auth()
    ws = product_ws(server.url, product)
    attempts = 20
    lock = threading.Lock()
    finished = threading.Event()
    calls, codes = [], []
    running = deepest = 0

    def again(*_):
        nonlocal running, deepest
        with lock:
            calls.append(1)
            last = len(calls) == attempts
            running += 1
            deepest = max(deepest, running)
        time.sleep(0.05)
        if not last:
            ws.disconnect()
            try:
                ws.connect()
            except MarketDataError as e:
                codes.append(type(e))
        with lock:
            running -= 1
        if last:
            finished.set()

    ws.on("unauthenticated", again)
    with pytest.raises(AuthError):
        ws.connect()
    # The first call did not wait for all the others.
    assert len(calls) < attempts
    assert finished.wait(TIMEOUT_S * 2)
    ws.disconnect()
    assert len(calls) == attempts
    assert codes == [AuthError] * (attempts - 1)
    # Each attempt waits for the next one's callback at most until that
    # disconnects.
    assert deepest <= 3
