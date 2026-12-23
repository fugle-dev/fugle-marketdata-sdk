"""What the ``*_async`` methods return; called from ``src/exit_gate.rs``."""


async def run(start):
    return await start()
