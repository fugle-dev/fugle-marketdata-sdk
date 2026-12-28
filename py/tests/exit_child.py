"""Run a script in a child process and check that it exits cleanly (#395, #397)."""
import os
import signal
import subprocess
import sys
import textwrap
import threading
import time

import pytest

PY_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# For a child to start, connect and exit on a slow CI runner.
CHILD_TIMEOUT_S = 30


# Python code a child runs first, so that Ctrl+C reaches it as SIGINT: the tests
# may run where it is ignored, which a child inherits.
HEED_CTRL_C = """
import signal, sys
signal.signal(signal.SIGINT, signal.default_int_handler)
if sys.platform == "win32":
    import ctypes
    ctypes.windll.kernel32.SetConsoleCtrlHandler(None, False)
"""

# Python code a child runs first, so that a script that fails says why and ends.
# Python waits for the non-daemon threads before it exits, among them the one that
# keeps the program running while a connection made by `connect()` lasts: a
# script that fails with one open would never end, and its test only time out.
# Only for what the main module raises, not for an error that is printed while
# the program goes on. Ctrl+C and `sys.exit()` keep their own ways out.
END_ON_ERROR = """
import os, sys
def _end_on_error(kind, error, traceback):
    sys.__excepthook__(kind, error, traceback)
    main = traceback is not None and traceback.tb_frame.f_code.co_name == "<module>"
    if main and issubclass(kind, Exception):
        sys.stdout.flush()
        sys.stderr.flush()
        os._exit(1)
sys.excepthook = _end_on_error
"""

# For a child that is to get a Ctrl+C of its own: on Windows that goes to every
# process of a console, so it gets one, without a window.
OWN_CONSOLE = {"creationflags": 0x08000000} if sys.platform == "win32" else {}

# Joins the console of the process argv[1] and presses Ctrl+C there for every
# line it reads.
_KEYBOARD = """
import ctypes, sys, time
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
def check(ok):
    if not ok:
        raise ctypes.WinError(ctypes.get_last_error())
kernel32.FreeConsole()
deadline = time.monotonic() + 10
while not kernel32.AttachConsole(int(sys.argv[1])):  # it may still be starting
    if time.monotonic() > deadline:
        check(False)
    time.sleep(0.01)
check(kernel32.SetConsoleCtrlHandler(None, True))  # not for this process
print("ready", flush=True)
for _ in sys.stdin:
    check(kernel32.GenerateConsoleCtrlEvent(0, 0))
    print("pressed", flush=True)
"""

# A daemon thread that the exit finds in Python code the SDK called, on a loop
# that takes its time there. Before 3.14 CPython then unwinds the thread's stack.
BUSY_LOOP = textwrap.dedent("""
    import asyncio, sys, threading, time
    inside = threading.Event()
    busy_in = None
    def be_busy():
        inside.set()
        end = time.monotonic() + 0.3
        while time.monotonic() < end:
            pass
    class Loop(asyncio.SelectorEventLoop):
        def busy(self, method):
            global busy_in
            if busy_in == method:
                busy_in = None
                be_busy()
        def create_future(self):
            self.busy("create_future")
            return super().create_future()
        def call_soon(self, *args, **kwargs):
            self.busy("call_soon")
            return super().call_soon(*args, **kwargs)
    def work():
        loop = Loop()
        asyncio.set_event_loop(loop)
        loop.run_until_complete(main())
        loop.run_forever()
    def run_until_inside():
        threading.Thread(target=work, daemon=True).start()
        assert inside.wait(15)
""")

# Ends the program with a daemon thread in Python code that it entered after the
# SDK's ``atexit`` handler, and stays in: ``stuck()``. The thread calls the SDK
# once ``exited`` is set. Before 3.14 CPython then unwinds its stack. Goes
# before the import of the SDK: handlers run last registered first.
STUCK_AT_EXIT = textwrap.dedent("""
    import asyncio, atexit, os, sys, threading, time
    exited, inside = threading.Event(), threading.Event()
    def stuck(*args, **kwargs):
        inside.set()
        while True:
            pass
    class SlowTeardown:
        # Finalization has started: time for the thread to ask for the GIL.
        def __del__(self, sleep=time.sleep, write=os.write):
            sleep(0.5)
            write(1, b"torn down")
    # Not a global of this module, which the thread's frames may keep alive.
    sys.slow_teardown = SlowTeardown()
    def after_the_sdk_handler():
        exited.set()
        print("inside", inside.wait(15), flush=True)
    atexit.register(after_the_sdk_handler)
""")


class Keyboard:
    """Presses Ctrl+C for ``proc``, started with ``**OWN_CONSOLE``: SIGINT, and
    on Windows the console event that the key causes."""

    def __init__(self, proc):
        self._proc = proc
        self._helper = None
        if sys.platform == "win32":
            self._helper = subprocess.Popen(
                [sys.executable, "-c", _KEYBOARD, str(proc.pid)],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                text=True,
                **OWN_CONSOLE,
            )
            try:
                self._expect("ready")
            except BaseException:
                proc.kill()
                self.close()
                raise

    def _expect(self, word):
        line = self._helper.stdout.readline().strip()
        assert line == word, f"no Ctrl+C could be sent: {line!r}"

    def ctrl_c(self):
        if self._helper is None:
            self._proc.send_signal(signal.SIGINT)
            return
        self._helper.stdin.write("\n")
        self._helper.stdin.flush()
        self._expect("pressed")

    def close(self):
        if self._helper is not None:
            self._helper.stdin.close()
            self._helper.wait()
            self._helper.stdout.close()


def press_ctrl_c(proc):
    """Ctrl+C until the child exits. One is not always enough, with or without
    the SDK: CPython can miss it if it arrives just as the main thread starts to
    wait for the non-daemon threads."""
    deadline = time.monotonic() + CHILD_TIMEOUT_S
    while True:
        proc.send_signal(signal.SIGINT)
        try:
            return proc.communicate(timeout=3)
        except subprocess.TimeoutExpired:
            if time.monotonic() > deadline:
                raise


def run_child(script, url, ctrl_c=False):
    """Its exit code, stdout and stderr. ``url`` is its ``sys.argv[1]``."""
    proc = subprocess.Popen(
        [sys.executable, "-c", script, url],
        cwd=PY_DIR,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        first = ""
        if ctrl_c:
            # Ends the readline() should the child get stuck before "up".
            watchdog = threading.Timer(CHILD_TIMEOUT_S, proc.kill)
            watchdog.start()
            first = proc.stdout.readline()
            watchdog.cancel()
            if first != "up\n":
                proc.kill()
                out, err = proc.communicate()
                pytest.fail(f"child not up, stdout: {first + out!r}, stderr: {err}")
            out, err = press_ctrl_c(proc)
        else:
            try:
                out, err = proc.communicate(timeout=CHILD_TIMEOUT_S)
            except subprocess.TimeoutExpired:
                proc.kill()
                out, err = proc.communicate()
                pytest.fail(
                    f"still running {CHILD_TIMEOUT_S}s later, stdout: {out!r}, stderr: {err}"
                )
    finally:
        # Only still running if something above raised.
        if proc.poll() is None:
            proc.kill()
            proc.communicate()
    return proc.returncode, first + out, err


def assert_clean(result, allowed=(0,)):
    returncode, _, err = result
    assert returncode in allowed, f"exit code {returncode}, stderr: {err}"
    for word in ("Fatal", "FATAL", "Segmentation", "panicked"):
        assert word not in err
