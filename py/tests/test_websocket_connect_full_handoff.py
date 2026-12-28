"""``connect()`` returns though the queue of ``messages()`` is full (#586).

It returns once the server's ``authenticated`` message has been delivered
(#415). With no callback for messages that is to the queue of ``messages()``,
which nobody can read before ``connect()`` has returned: a stream reader that
waited for room there first left the two waiting for each other.
"""
import json
import threading
import time

import pytest

from tests.ws_loopback import (
    OP_TEXT,
    PANIC_ENV,
    TIMEOUT_S,
    InProcessLoopbackServer,
    disconnect_quietly,
    is_debug_build,
    product_ws,
)

PRODUCTS = [pytest.param("stock", id="stock"), pytest.param("futopt", id="futopt")]

hard_timeout = pytest.mark.timeout(60, method="thread")

# How many messages wait for an iterator when old ones are not to
# (`FRESH_HANDOFF_CAPACITY`).
FRESH_CAPACITY = 256


def data(name):
    return {"event": "data", "data": {"name": name}, "channel": "trades"}


def name_of(message):
    return message["data"]["name"] if message["event"] == "data" else message["event"]


class Server:
    """Sends ``before`` data frames ahead of its ``authenticated``."""

    def __init__(self, server, before):
        self.url = server.url
        self._server = server._server
        replies = self._server._replies

        def with_frames_before(frame):
            sent = replies(frame)
            if frame.get("event") == "auth":
                return [data(f"before-{i}") for i in range(before)] + sent
            return sent

        self._server._replies = with_frames_before

    def send(self, *names):
        for send in list(self._server._senders.values()):
            for name in names:
                send(OP_TEXT, json.dumps(data(name)).encode())


@pytest.fixture
def server():
    with InProcessLoopbackServer() as srv:
        yield srv


def start_connect(ws):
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


def wait_until(done, what):
    deadline = time.monotonic() + TIMEOUT_S
    while not done():
        assert time.monotonic() < deadline, f"timed out waiting for {what}"
        time.sleep(0.005)


def assert_returns(connecting):
    thread, outcome = connecting
    thread.join(TIMEOUT_S)
    assert not thread.is_alive(), "connect() did not return"
    assert outcome == [None]


def read(ws, count):
    messages = ws.messages()
    return [name_of(messages.recv_timeout(TIMEOUT_S * 1000)) for _ in range(count)]


# As many messages before `authenticated` as `message_buffer` holds, so
# `authenticated` is dropped; the next one then finds the iterators' queue full.
@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
@pytest.mark.parametrize("buffer", [1, 5])
def test_a_message_after_a_dropped_authenticated(server, tmp_path, monkeypatch, product, buffer):
    if not is_debug_build():
        pytest.skip("release build: nothing holds the stream reader")
    monkeypatch.setenv(PANIC_ENV, f"ws_hold_handoff:{tmp_path}")
    source = Server(server, before=buffer)
    ws = product_ws(source.url, product, message_buffer=buffer)
    connecting = start_connect(ws)
    try:
        # The reader has moved one message on, which leaves room for one.
        wait_until((tmp_path / "reached").exists, "the first message")
        assert ws.messages_dropped_total() == 1, "`authenticated` was not dropped"
        source.send("kept", "dropped")
        wait_until(lambda: ws.messages_dropped_total() == 2, "the second drop")
        (tmp_path / "go").touch()
        assert_returns(connecting)

        assert read(ws, buffer + 1) == [f"before-{i}" for i in range(buffer)] + ["kept"]
        assert ws.messages_dropped_total() == 2
    finally:
        (tmp_path / "go").touch()
        disconnect_quietly(ws)


# The iterators' queue is shorter than core's here, so it is `authenticated`
# itself that finds it full. Nothing is dropped.
@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
@pytest.mark.parametrize(
    "settings",
    [
        pytest.param({"message_overflow": "drop_oldest"}, id="drop_oldest"),
        pytest.param({"message_max_age_ms": 60_000}, id="max_age"),
        pytest.param({"message_overflow": "unbounded", "message_max_age_ms": 60_000}, id="unbounded_max_age"),
    ],
)
def test_authenticated_behind_a_full_queue(server, product, settings):
    source = Server(server, before=FRESH_CAPACITY)
    ws = product_ws(source.url, product, **settings)
    connecting = start_connect(ws)
    try:
        assert_returns(connecting)
        source.send("after")
        expected = [f"before-{i}" for i in range(FRESH_CAPACITY)] + ["authenticated", "after"]
        assert read(ws, len(expected)) == expected
        assert ws.messages_dropped_total() == 0
    finally:
        disconnect_quietly(ws)


# One message fewer, and `authenticated` still fits: it is there on return.
@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
def test_authenticated_that_fits_is_there_on_return(server, product):
    source = Server(server, before=FRESH_CAPACITY - 1)
    ws = product_ws(source.url, product, message_overflow="drop_oldest")
    connecting = start_connect(ws)
    try:
        assert_returns(connecting)
        messages = ws.messages()
        names = [name_of(messages.try_recv()) for _ in range(FRESH_CAPACITY)]
        assert names[-1] == "authenticated"
        assert ws.messages_dropped_total() == 0
    finally:
        disconnect_quietly(ws)


# With room in the queue, `connect()` waits for `authenticated` as before: it
# does not return while the reader is held after the first message, which is the
# one ahead of `authenticated`, or `authenticated` itself, not reported yet.
@hard_timeout
@pytest.mark.parametrize("product", PRODUCTS)
@pytest.mark.parametrize("before", [1, 0])
def test_no_early_return_while_there_is_room(server, tmp_path, monkeypatch, product, before):
    if not is_debug_build():
        pytest.skip("release build: nothing holds the stream reader")
    monkeypatch.setenv(PANIC_ENV, f"ws_hold_handoff:{tmp_path}")
    source = Server(server, before=before)
    ws = product_ws(source.url, product)
    connecting = start_connect(ws)
    try:
        wait_until((tmp_path / "reached").exists, "the first message")
        thread, _ = connecting
        thread.join(0.5)
        assert thread.is_alive(), "connect() returned before `authenticated` was delivered"
        (tmp_path / "go").touch()
        assert_returns(connecting)
        messages = ws.messages()
        names = [name_of(messages.try_recv()) for _ in range(before + 1)]
        assert names == [f"before-{i}" for i in range(before)] + ["authenticated"]
    finally:
        (tmp_path / "go").touch()
        disconnect_quietly(ws)
