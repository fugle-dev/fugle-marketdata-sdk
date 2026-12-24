"""What the ``*_async`` methods return; called from ``src/exit_gate.rs``."""
import asyncio


async def run(start):
    # Not in a variable: a call that fails would keep itself alive until the
    # next garbage collection, by way of the traceback.
    return await _or_pending(start())


def _or_pending(awaitable):
    # `None`: a daemon thread, and the program is exiting.
    return pending() if awaitable is None else awaitable


def pending():
    return asyncio.get_running_loop().create_future()
