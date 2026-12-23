"""The programs behind ``test_fork_first_connection.py`` (#424).

``first_connection_child.py serve CERT KEY`` is a TLS server for both clients.
``first_connection_child.py ws|rest DELAY_S PORT CA|insecure`` starts the
process's first connection or request on a thread, forks that long after, and
has the child make its own. Prints ``ok`` and exits 0 if the child exited 0 and
the parent's own connection or request went through.
"""
import os
import signal
import ssl
import sys
import threading
import time
import warnings
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from ws_loopback import _Server  # noqa: E402

# A forked child that is stuck is killed after this long.
CHILD_TIMEOUT_S = 8
# How long the parent's own use may take once the child is gone.
PARENT_TIMEOUT_S = 5


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):  # noqa: N802 - name fixed by BaseHTTPRequestHandler
        self.send_response(200)
        self.send_header("Content-Length", "2")
        self.end_headers()
        self.wfile.write(b"{}")

    def log_message(self, *args):
        pass


class Server(ThreadingHTTPServer):
    daemon_threads = True

    def handle_error(self, request, client_address):
        pass  # a parent that exits in the middle of its handshake


def serve(cert, key):
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)

    class TlsWebSocketServer(_Server):
        def _serve(self, conn, index=0):
            try:
                conn = context.wrap_socket(conn, server_side=True)
            except OSError:
                return
            super()._serve(conn, index)

    websocket = TlsWebSocketServer()
    websocket.start()
    rest = Server(("127.0.0.1", 0), Handler)
    rest.socket = context.wrap_socket(rest.socket, server_side=True, do_handshake_on_connect=False)
    threading.Thread(target=rest.serve_forever, daemon=True).start()
    print(websocket.port, rest.server_port, flush=True)
    sys.stdin.read()


def client(mode, delay, port, ca):
    # Python 3.12+ warns about forking a process that has threads.
    warnings.simplefilter("ignore", DeprecationWarning)
    from fugle_marketdata import RestClient, WebSocketClient

    tls = {"tls_accept_invalid_certs": True} if ca == "insecure" else {"tls_ca_file": ca}
    messages = []
    if mode == "rest":
        rest = RestClient(api_key="test-key", base_url=f"https://127.0.0.1:{port}", **tls)

        def use():
            assert rest.stock.intraday.quote("2330") == {}

    else:
        stock = WebSocketClient(api_key="test-key", base_url=f"wss://127.0.0.1:{port}", **tls).stock
        stock.on("message", messages.append)

        def use():
            stock.connect()
            stock.subscribe("trades", "2330")
            while len(messages) < 2:
                time.sleep(0.005)

    failures = []

    def parent_use():
        try:
            use()
        except BaseException as e:  # noqa: BLE001 - reported below
            failures.append(e)

    parent = threading.Thread(target=parent_use, daemon=True)
    parent.start()
    # Not ``sleep``, which is too coarse for the shortest delays.
    started = time.perf_counter()
    while time.perf_counter() - started < delay:
        pass
    pid = os.fork()
    if not pid:
        status = 1
        try:
            signal.alarm(CHILD_TIMEOUT_S)
            messages.clear()
            use()
            status = 0
        except BaseException as e:  # noqa: BLE001 - reported, then exit
            os.write(2, f"child: {e!r}\n".encode())
        finally:
            os._exit(status)
    status = os.waitpid(pid, 0)[1]
    parent.join(PARENT_TIMEOUT_S)
    if status:
        # A signal number (9, 14) or the exit code shifted by 8.
        result = f"child wait status {status}"
    elif parent.is_alive():
        result = "the parent's own use did not finish"
    elif failures:
        result = f"the parent's own use failed: {failures[0]!r}"
    elif mode == "ws" and not stock.is_connected():
        result = "the parent's connection was lost"
    else:
        result = "ok"
    print(result, flush=True)
    os._exit(0 if result == "ok" else 1)


if __name__ == "__main__":
    if sys.argv[1] == "serve":
        serve(*sys.argv[2:])
    else:
        client(sys.argv[1], float(sys.argv[2]), int(sys.argv[3]), sys.argv[4])
