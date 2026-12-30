"""A ``subscribe_async()`` cancelled while the outbound queue is full is still
sent once the server reads again (#628)."""
import asyncio
import json
import socket
import threading

from tests.ws_loopback import (
    OP_CLOSE,
    OP_TEXT,
    _handshake,
    _read_frame,
    _send_frame,
    disconnect_quietly,
    product_ws,
)

# Far more than the sockets' buffers take.
BIG = "x" * (12 << 20)


class StalledServer:
    """Authenticates one connection, then reads nothing until ``read()``."""

    def __init__(self):
        self.symbols = []
        self._read = threading.Event()
        self._listener = socket.socket()
        self._listener.bind(("127.0.0.1", 0))
        self._listener.listen(1)
        self.url = "ws://127.0.0.1:%d" % self._listener.getsockname()[1]
        threading.Thread(target=self._serve, daemon=True).start()

    def _serve(self):
        conn, _ = self._listener.accept()
        with conn:
            try:
                _handshake(conn)
                _read_frame(conn)  # auth
                _send_frame(conn, OP_TEXT, b'{"event":"authenticated"}')
                self._read.wait()
                while True:
                    opcode, payload = _read_frame(conn)
                    if opcode == OP_CLOSE:
                        _send_frame(conn, OP_CLOSE, payload)
                        return
                    if opcode == OP_TEXT:
                        data = json.loads(payload).get("data") or {}
                        self.symbols.append(data.get("symbol"))
            except (ConnectionError, OSError):
                pass

    def read(self):
        self._read.set()

    def close(self):
        self._read.set()
        self._listener.close()


async def test_cancelled_waiting_for_a_full_queue_is_still_sent():
    server = StalledServer()
    ws = product_ws(server.url, "stock")
    try:
        await ws.connect_async()
        # The writer gets stuck in this one.
        await ws.subscribe_async("trades", BIG)
        # Subscribe until a call has to wait for room in the queue.
        for number in range(500):
            symbol = "s%d" % number
            waiting = asyncio.ensure_future(ws.subscribe_async("trades", symbol))
            done, _ = await asyncio.wait({waiting}, timeout=1)
            if not done:
                break
        else:
            raise AssertionError("the queue never filled")

        waiting.cancel()
        await asyncio.wait({waiting})
        assert waiting.cancelled()

        server.read()
        for _ in range(1000):
            if symbol in server.symbols:
                break
            await asyncio.sleep(0.01)
        assert symbol in server.symbols, "cancelled call not sent"
    finally:
        server.close()
        disconnect_quietly(ws)
