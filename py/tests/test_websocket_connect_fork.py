"""A signal handler that forks while a blocking ``connect()`` is in progress and
then returns: the child's call raises, whatever moment the fork falls on (#510).

It used to return as if connected, with a keepalive thread that never let the
child exit, or to panic waiting for the parent's stream reader, when the
connection had just been made or had just failed.

The moments are reached through what the call itself runs, not by timing: it
asks ``threading.main_thread()`` before each of its steps, callbacks run while
it waits for them, and it sets attributes of the error it raises.
"""
import sys
import textwrap

import pytest

from tests.test_websocket_connect_sigint import CLIENT, Child, debug_env, server  # noqa: F401

pytestmark = [
    pytest.mark.skipif(sys.platform == "win32", reason="no fork"),
    pytest.mark.timeout(120, method="thread"),
]

FORKED = "a signal handler forked during connect()"

SCRIPT = CLIENT + textwrap.dedent("""
    from fugle_marketdata import AuthError
    moment, raises = MOMENT, RAISES
    parent = os.getpid()
    forked, events = [], []

    class Raised(Exception):
        pass

    def handler(*_):
        if forked:
            return
        if moment == "result":
            time.sleep(0.6)  # the result is in by now
        forked.append(os.fork())
        if not forked[0]:
            # Ends the child should it be stuck.
            signal.signal(signal.SIGALRM, signal.SIG_DFL)
            signal.alarm(10)
            if raises:
                raise Raised
    signal.signal(signal.SIGUSR1, handler)
    signal.signal(signal.SIGALRM, handler)

    if moment in ("admission", "connect", "keepalive", "result"):
        step = {"admission": 1, "connect": 2, "result": 2, "keepalive": 3}[moment]
        main_thread = threading.main_thread
        steps = []
        def at_step():
            steps.append(1)
            if len(steps) == step:
                if moment == "result":
                    signal.setitimer(signal.ITIMER_REAL, 0.05)
                else:
                    signal.raise_signal(signal.SIGUSR1)
            return main_thread()
        threading.main_thread = at_step

    if moment == "error":
        def set_attribute(self, name, value):
            os.kill(os.getpid(), signal.SIGUSR1)
            Exception.__setattr__(self, name, value)
        AuthError.__setattr__ = set_attribute

    def outcome_callback(name):
        def callback(*_):
            if os.getpid() != parent:
                return
            events.append(name)
            if moment in ("callback", "slow callback"):
                os.kill(parent, signal.SIGUSR1)
                time.sleep(0.3 if moment == "slow callback" else 0)
        return callback
    for name in ("authenticated", "unauthenticated"):
        ws.on(name, outcome_callback(name))

    try:
        enter(ws)
        outcome = "returned"
    except Exception as e:
        outcome = "%s %s" % (type(e).__name__, FORKED in str(e))

    assert forked, "did not fork"
    if not forked[0]:
        keepalives = [t.name for t in threading.enumerate() if "keepalive" in t.name]
        say("child", outcome, ws.is_connected(), keepalives)
        client.set_credentials(api_key="good")
        ws.connect()
        say("child connected", ws.is_connected())
        ws.disconnect()
        # Then to its end, as any program: that must not wait for anything.
    else:
        status = os.waitpid(forked[0], 0)[1]
        say("parent", outcome, status, ws.is_connected(), events)
        if ws.is_connected():
            say("latency", ws.measure_latency(timeout_ms=5000) > 0)
        ws.disconnect()
""").replace("FORKED", repr(FORKED))


# The keepalive thread starts only once connected, and only a failure makes an
# error.
MOMENTS = [
    pytest.param(moment, key, id=f"{moment}-{'succeeds' if key == 'good' else 'fails'}")
    for moment in ("admission", "connect", "result", "keepalive", "callback", "slow callback", "error")
    for key in ("good", "bad")
    if (moment, key) not in (("keepalive", "bad"), ("error", "good"))
]


@pytest.mark.parametrize("raises", [False, True], ids=["returns", "raises"])
@pytest.mark.parametrize("product, how", [("stock", "connect"), ("futopt", "with")])
@pytest.mark.parametrize("moment, key", MOMENTS)
def test_the_child_gets_an_error_and_exits(server, debug_env, moment, key, product, how, raises):  # noqa: F811
    if moment == "error" and raises:
        pytest.skip("what the handler raises there belongs to the attribute")
    server.require_credential("good")
    script = SCRIPT.replace("MOMENT", repr(moment)).replace("RAISES", repr(raises))
    # Holds the result back until the handler runs.
    env = debug_env("ws_slow_settle") if moment == "result" else None
    with Child(script, server.url, product, how, key=key, env=env) as child:
        lines = child.finish()
    if how == "with" and key == "good":
        # The parent's block ran; the child's did not. Its exit closed the
        # connection.
        assert lines.pop(lines.index("the block ran")) == "the block ran"
        assert "the block ran" not in lines
    raised = "Raised False" if raises else "ConnectionError True"
    connected = key == "good" and how == "connect"
    parent = "returned" if key == "good" else "AuthError False"
    callback = "authenticated" if key == "good" else "unauthenticated"
    expected = [
        f"child {raised} False []",
        "child connected True",
        f"parent {parent} 0 {connected} {[callback]}",
    ]
    assert lines == expected + (["latency True"] if connected else [])


HELD = CLIENT + textwrap.dedent("""
    directory, raises = os.environ["HOLD_DIR"], RAISES
    path = lambda name: os.path.join(directory, name)
    forked = []

    class Raised(Exception):
        pass

    def wait_for(name):
        deadline = time.monotonic() + 20
        while not os.path.exists(path(name)):
            assert time.monotonic() < deadline, "timed out waiting for " + name
            time.sleep(0.001)

    def handler(*_):
        # The main thread is between two looks at the result, which is made,
        # and another thread takes the lock its owner takes when dropped.
        open(path("go"), "w").close()
        wait_for("done")
        wait_for("locked")
        forked.append(os.fork())
        if forked[0]:
            open(path("unlock"), "w").close()
            return
        # Ends the child should it be stuck.
        signal.alarm(10)
        if raises:
            raise Raised
    signal.signal(signal.SIGUSR1, handler)

    def interrupt():
        wait_for("reached")
        os.kill(os.getpid(), signal.SIGUSR1)
    threading.Thread(target=interrupt, daemon=True).start()

    try:
        ws.connect()
        outcome = "returned"
    except Exception as e:
        outcome = "%s %s" % (type(e).__name__, FORKED in str(e))

    assert forked, "did not fork"
    if not forked[0]:
        say("child", outcome, ws.is_connected())
        ws.connect()
        say("child connected", ws.is_connected())
        ws.disconnect()
    else:
        status = os.waitpid(forked[0], 0)[1]
        say("parent", outcome, status, ws.is_connected())
        say("latency", ws.measure_latency(timeout_ms=5000) > 0)
        ws.disconnect()
""").replace("FORKED", repr(FORKED))


# The result holds the connect's place, which it gives up when dropped, taking
# a lock. The child drops that result, and has no thread to release the lock
# (#568).
@pytest.mark.parametrize("raises", [False, True], ids=["returns", "raises"])
@pytest.mark.parametrize("product", ["stock", "futopt"])
@pytest.mark.parametrize("step", ["admission", "connect"])
def test_forked_with_the_result_in_and_the_lock_held(server, debug_env, tmp_path, step, product, raises):  # noqa: F811
    env = debug_env(f"ws_hold_outcome_{step}:{tmp_path}")
    env["HOLD_DIR"] = str(tmp_path)
    script = HELD.replace("RAISES", repr(raises))
    with Child(script, server.url, product, key="good", env=env) as child:
        lines = child.finish()
    raised = "Raised False" if raises else "ConnectionError True"
    assert lines == [
        f"child {raised} False",
        "child connected True",
        "parent returned 0 True",
        "latency True",
    ]
