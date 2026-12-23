"""The forking program behind ``test_rest_fork.py`` (#414).

Run as ``fork_child.py SCENARIO HOST`` in a process of its own, so no thread of the
test process is around when it forks. ``fork_child.py serve`` is its server: it
answers every request with the path's last segment as ``symbol`` and the API
key it came with, over keep-alive HTTP/1.1.

Prints ``ok`` and exits 0, or says what went wrong.
"""
import json
import os
import random
import signal
import subprocess
import sys
import threading
import time
import warnings
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

CHILDREN = 4
REQUESTS = 50
# A forked child that is stuck is killed after this long.
CHILD_TIMEOUT_S = 15


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):  # noqa: N802 - name fixed by BaseHTTPRequestHandler
        time.sleep(1 if self.path.endswith("slow") else random.random() * 0.004)
        body = json.dumps({
            "symbol": self.path.split("/")[-1],
            "key": self.headers["X-API-KEY"],
            "pad": "x" * 2000,
        }).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


class Server(ThreadingHTTPServer):
    daemon_threads = True
    request_queue_size = 128


def serve():
    server = Server(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    print(server.server_port, flush=True)
    sys.stdin.read()


def check(client, prefix, count=REQUESTS):
    for i in range(count):
        symbol = f"{prefix}-{i}"
        got = client.stock.intraday.quote(symbol)["symbol"]
        assert got == symbol, f"asked {symbol}, got the answer for {got}"


def fork(body):
    """Run ``body`` in a forked child; its pid."""
    pid = os.fork()
    if pid:
        return pid
    status = 1
    try:
        signal.alarm(CHILD_TIMEOUT_S)
        body()
        status = 0
    except BaseException as e:  # noqa: BLE001 - reported, then exit
        os.write(2, f"child: {e!r}\n".encode())
    finally:
        os._exit(status)


def wait(pids):
    failed = [status for status in (os.waitpid(pid, 0)[1] for pid in pids) if status]
    assert not failed, f"{len(failed)} of {len(pids)} children failed: {failed}"


def distinct_symbols(client):
    """Children and the parent request different symbols at the same time,
    over a client with pooled connections."""
    check(client, "warm", 3)
    # Taken before the fork, as well as through the client after it.
    intraday = client.stock.intraday

    def child(n):
        check(client, f"child{n}")
        assert intraday.quote(f"taken{n}")["symbol"] == f"taken{n}"

    for _ in range(3):
        pids = [fork(lambda n=n: child(n)) for n in range(CHILDREN)]
        check(client, "parent")
        wait(pids)
    check(client, "after")


def busy_parent(client):
    """Forks while other threads are requesting and changing the credential."""
    stop = threading.Event()
    errors = []

    def request(n):
        try:
            while not stop.is_set():
                check(client, f"thread{n}", 20)
        except BaseException as e:  # noqa: BLE001 - asserted below
            errors.append(e)

    def rotate():
        while not stop.is_set():
            client.set_credentials(api_key="rotated")

    def child(n):
        check(client, f"child{n}", 3)
        client.set_credentials(api_key=f"child{n}")
        assert client.stock.intraday.quote("own")["key"] == f"child{n}"

    threads = [threading.Thread(target=request, args=(n,)) for n in range(4)]
    threads.append(threading.Thread(target=rotate))
    for thread in threads:
        thread.start()
    try:
        for round_ in range(10):
            wait([fork(lambda n=n: child(n)) for n in range(CHILDREN)])
    finally:
        stop.set()
        for thread in threads:
            thread.join()
    assert not errors, errors[0]


def child_drops_client(client):
    """A child that lets go of the client leaves the parent's connections
    alone, and a grandchild opens its own."""
    check(client, "warm", 3)
    holder = [client]

    def drop():
        holder.clear()

    wait([fork(drop)])
    check(client, "parent", 5)

    def child():
        check(client, "child", 5)
        wait([fork(lambda: check(client, "grandchild", 5))])
        check(client, "child-again", 5)

    wait([fork(child)])
    check(client, "after", 5)


class Interrupted(BaseException):
    pass


def interrupt_a_call(client):
    """A signal ends a call on the main thread; its request goes on (#439)."""

    def handler(*_):
        raise Interrupted

    signal.signal(signal.SIGUSR1, handler)
    timer = threading.Timer(0.05, os.kill, (os.getpid(), signal.SIGUSR1))
    timer.start()
    try:
        client.stock.intraday.quote("slow")
        time.sleep(5)
    except Interrupted:
        pass
    else:
        raise AssertionError("not interrupted")
    timer.join()


def interrupted_call(client):
    """Forks, on the main thread and on another, while the request of an
    interrupted call is under way. The child's own calls work, and can be
    interrupted too: the thread that forked is its main thread."""

    def child():
        check(client, "child", 5)
        interrupt_a_call(client)
        check(client, "child-again", 5)

    interrupt_a_call(client)
    pids = [fork(child)]
    thread = threading.Thread(target=lambda: pids.append(fork(child)))
    thread.start()
    thread.join()
    check(client, "parent")
    wait(pids)


SCENARIOS = {
    f.__name__: f
    for f in (distinct_symbols, busy_parent, child_drops_client, interrupted_call)
}


def main(scenario, host):
    # Python 3.12+ warns about forking a process that has threads, which is
    # what `busy_parent` is about.
    warnings.simplefilter("ignore", DeprecationWarning)
    from fugle_marketdata import RestClient

    server = subprocess.Popen(
        [sys.executable, os.path.abspath(__file__), "serve"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        url = f"http://{host}:{int(server.stdout.readline())}"
        holder = RestClient(api_key="test-key", base_url=url)
        SCENARIOS[scenario](holder)
    finally:
        server.stdin.close()
        server.wait(timeout=5)
    print("ok")


if __name__ == "__main__":
    if sys.argv[1] == "serve":
        serve()
    else:
        main(*sys.argv[1:])
