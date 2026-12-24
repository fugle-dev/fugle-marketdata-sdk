"""What the ``*_async`` methods return; called from ``src/exit_gate.rs``."""
import asyncio


async def run(start):
    awaitable = start()
    if awaitable is None:  # a daemon thread, and the program is exiting
        awaitable = never()
    return await awaitable


async def never():
    await asyncio.get_running_loop().create_future()
