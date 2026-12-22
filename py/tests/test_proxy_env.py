"""REST and WebSocket go through the proxy named in the environment.

The environment is read once per process, so each client runs in a child
process started with its own. ``proxied.test`` resolves nowhere: a request
reaches the loopback server only if the proxy received the name.
"""
import base64
import os
import socket
import subprocess
import sys
import threading

import pytest

from tests.rest_loopback import RestLoopbackServer
from tests.ws_loopback import LoopbackServer

# Percent-encoded in the URL, sent decoded.
USERINFO = "proxyuser:sekret%40pass"
AUTHORIZATION = "Basic " + base64.b64encode(b"proxyuser:sekret@pass").decode()

REST = """
client = RestClient(api_key="k", base_url=URL)
try:
    client.stock.intraday.quote(symbol="2330")
except MarketDataError as error:
    print(error.code, error, repr(error))
"""

WEBSOCKET = """
client = WebSocketClient(api_key="test-key", base_url=URL).stock
client.on("error", lambda *args: print("event", args))
try:
    client.connect()
    print("connected")
    client.disconnect()
except MarketDataError as error:
    print(error.code, error, repr(error))
"""

WEBSOCKET_ASYNC = """
async def main():
    client = WebSocketClient(api_key="test-key", base_url=URL).stock
    try:
        await client.connect_async()
        print("connected")
        await client.disconnect_async()
    except MarketDataError as error:
        print(error.code, error, repr(error))
asyncio.run(main())
"""


class ConnectProxy:
    """A ``CONNECT`` proxy that opens every tunnel to 127.0.0.1."""

    def __init__(self, status=200):
        self.status = status
        self.requests = []
        self._listener = socket.socket()
        self._listener.bind(("127.0.0.1", 0))
        self._listener.listen()
        self.address = "127.0.0.1:%d" % self._listener.getsockname()[1]
        threading.Thread(target=self._accept, daemon=True).start()

    def close(self):
        self._listener.close()

    def _accept(self):
        while True:
            try:
                client, _ = self._listener.accept()
            except OSError:
                return
            threading.Thread(target=self._serve, args=(client,), daemon=True).start()

    def _serve(self, client):
        head = b""
        while not head.endswith(b"\r\n\r\n"):
            byte = client.recv(1)
            if not byte:
                return
            head += byte
        lines = head.decode().split("\r\n")
        headers = dict(line.split(": ", 1) for line in lines[1:] if line)
        self.requests.append((lines[0], headers.get("Proxy-Authorization")))
        if self.status != 200:
            client.sendall(b"HTTP/1.1 %d Refused\r\nContent-Length: 0\r\n\r\n" % self.status)
            client.close()
            return
        port = int(lines[0].split()[1].rsplit(":", 1)[1])
        server = socket.create_connection(("127.0.0.1", port))
        client.sendall(b"HTTP/1.1 200 Connection established\r\n\r\n")
        threading.Thread(target=_pump, args=(server, client), daemon=True).start()
        _pump(client, server)


def _pump(source, target):
    try:
        while True:
            data = source.recv(65536)
            if not data:
                break
            target.sendall(data)
    except OSError:
        pass
    try:
        target.shutdown(socket.SHUT_WR)
    except OSError:
        pass


@pytest.fixture
def proxy():
    server = ConnectProxy()
    yield server
    server.close()


def run(body, url, **variables):
    """Run ``body`` in a child whose only proxy variables are ``variables``."""
    env = {k: v for k, v in os.environ.items() if not k.lower().endswith("_proxy")}
    env.update(variables)
    prelude = (
        "import asyncio\n"
        "from fugle_marketdata import MarketDataError, RestClient, WebSocketClient\n"
        "URL = %r\n" % url
    )
    child = subprocess.run(
        [sys.executable, "-c", prelude + body],
        env=env,
        cwd=os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
        capture_output=True,
        text=True,
        timeout=25,
    )
    assert child.returncode == 0, child.stderr
    output = child.stdout + child.stderr
    for secret in ("sekret", "proxyuser"):
        assert secret not in output
    return child.stdout


def port_of(url):
    return url.rsplit(":", 1)[1]


def test_rest_goes_through_http_proxy(proxy):
    with RestLoopbackServer() as server:
        port = port_of(server.url)
        out = run(
            REST,
            "http://proxied.test:%s" % port,
            HTTP_PROXY="http://%s@%s" % (USERINFO, proxy.address),
        )
    # The server's own 401: the request arrived.
    assert "Unauthorized" in out
    assert server.requests
    assert proxy.requests == [("CONNECT proxied.test:%s HTTP/1.1" % port, AUTHORIZATION)]


@pytest.mark.parametrize("body", [WEBSOCKET, WEBSOCKET_ASYNC], ids=["callback", "asyncio"])
def test_websocket_goes_through_http_proxy(proxy, body):
    with LoopbackServer() as server:
        port = port_of(server.url)
        out = run(
            body,
            "ws://proxied.test:%s" % port,
            http_proxy="http://%s@%s" % (USERINFO, proxy.address),
        )
    assert "connected" in out, out
    assert proxy.requests == [("CONNECT proxied.test:%s HTTP/1.1" % port, AUTHORIZATION)]


@pytest.mark.parametrize("body", [REST, WEBSOCKET], ids=["rest", "websocket"])
def test_no_proxy_connects_directly(proxy, body):
    scheme = "http" if body is REST else "ws"
    out = run(
        body,
        "%s://proxied.invalid:1" % scheme,
        HTTP_PROXY="http://" + proxy.address,
        NO_PROXY=".invalid",
    )
    assert "connected" not in out
    assert "via proxy" not in out
    assert proxy.requests == []


@pytest.mark.parametrize(
    "body,scheme,code",
    [(REST, "https", "2001"), (WEBSOCKET, "wss", "3002"), (WEBSOCKET_ASYNC, "wss", "3002")],
    ids=["rest", "callback", "asyncio"],
)
def test_proxy_refusal_names_the_proxy_without_credentials(body, scheme, code):
    proxy = ConnectProxy(status=407)
    try:
        out = run(
            body,
            "%s://proxied.test" % scheme,
            HTTPS_PROXY="http://%s@%s" % (USERINFO, proxy.address),
        )
    finally:
        proxy.close()
    assert code in out and "407" in out, out
    assert "http://" + proxy.address in out, out


@pytest.mark.parametrize("body,scheme", [(REST, "https"), (WEBSOCKET, "wss")], ids=["rest", "websocket"])
def test_unsupported_proxy_is_a_config_error(body, scheme):
    out = run(
        body,
        "%s://proxied.test" % scheme,
        HTTPS_PROXY="socks5://proxyuser:sekret@127.0.0.1:1",
    )
    assert "1004" in out and "HTTPS_PROXY" in out, out
