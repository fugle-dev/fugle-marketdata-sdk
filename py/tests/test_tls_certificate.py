"""A server certificate the client rejects is code 2013 with ``source_kind``
``auth``, in the exception classes of 2001 (REST) and 3002 (WebSocket) (#456).

Needs the ``openssl`` command for the certificate; skipped without it.
"""
import asyncio
import shutil
import socket
import ssl
import subprocess
import threading

import pytest

from fugle_marketdata import (
    ConnectionError as FugleConnectionError,
    ReconnectConfig,
    RestClient,
    WebSocketClient,
    WebSocketError,
)

pytestmark = [
    pytest.mark.skipif(shutil.which("openssl") is None, reason="needs openssl"),
    pytest.mark.timeout(20, method="thread"),
]


@pytest.fixture(scope="module")
def port(tmp_path_factory):
    """The port of a TLS server whose self-signed certificate nobody trusts."""
    path = tmp_path_factory.mktemp("tls")
    key, cert = str(path / "key.pem"), str(path / "cert.pem")
    subprocess.run(
        ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
         "-subj", "/CN=loopback", "-keyout", key, "-out", cert],
        check=True, capture_output=True,
    )
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    listener = socket.create_server(("127.0.0.1", 0))

    def serve():
        while True:
            try:
                conn, _ = listener.accept()
            except OSError:
                return  # closed
            try:
                context.wrap_socket(conn, server_side=True).close()
            except OSError:
                conn.close()  # the client turned the certificate down

    threading.Thread(target=serve, daemon=True).start()
    yield listener.getsockname()[1]
    listener.close()


def _assert_rejected(excinfo, cls):
    assert type(excinfo.value) is cls
    assert (excinfo.value.code, excinfo.value.source_kind) == (2013, "auth")
    assert "invalid peer certificate" in excinfo.value.message


def test_rest(port):
    client = RestClient(api_key="test-key", base_url=f"https://127.0.0.1:{port}")
    with pytest.raises(FugleConnectionError) as excinfo:
        client.stock.intraday.quote(symbol="2330")
    _assert_rejected(excinfo, FugleConnectionError)


def _ws(port, product):
    client = WebSocketClient(
        api_key="test-key",
        base_url=f"wss://127.0.0.1:{port}",
        reconnect=ReconnectConfig.disabled(),
    )
    return getattr(client, product)


@pytest.mark.parametrize("product", ["stock", "futopt"])
def test_websocket_connect(port, product):
    with pytest.raises(WebSocketError) as excinfo:
        _ws(port, product).connect()
    _assert_rejected(excinfo, WebSocketError)


@pytest.mark.parametrize("product", ["stock", "futopt"])
def test_websocket_connect_async(port, product):
    async def run():
        with pytest.raises(WebSocketError) as excinfo:
            await _ws(port, product).connect_async()
        _assert_rejected(excinfo, WebSocketError)

    asyncio.run(run())
