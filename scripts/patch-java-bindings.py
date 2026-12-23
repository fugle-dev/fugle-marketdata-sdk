#!/usr/bin/env python3
"""Make the generated Java async calls hold no thread while they wait (#468).

    python3 scripts/patch-java-bindings.py [DIR]
    # DIR defaults to bindings/java/src/main/java/tw/com/fugle/marketdata/generated

`make gen-java` runs this right after uniffi-bindgen-java. Do not run it by
hand on committed files: it refuses files that are already patched.

Why
---
uniffi-bindgen-java 0.2.1 runs each async call on a thread of
`ForkJoinPool.commonPool()` that spins until the call completes:

- as many waiting calls as the pool has threads (about one per CPU core) keep
  every later one, `disconnect()` included, from starting, and the
  application's own use of that pool too;
- `cancel()` frees the Rust future while that thread may still use it, which
  can crash the JVM.

The replacement polls when Rust says the call can go on, on two daemon threads
of its own, and never uses a freed future. It completes the call's future on
other threads, as that runs what the application chained to it. The first poll runs on the calling
thread, as in the C# binding. The C ABI, the Rust side and the checksums are
unchanged.

When to delete
--------------
When the generator is upgraded: 0.6 takes an executor and does not block. It
needs uniffi 0.33, and the workspace pins `=0.29.4` (see
patch-csharp-bindings.py). Check then on which threads it runs the calls; the
tests are in WaitingCallsTest.java.

Each REPLACEMENTS text must occur exactly once. If the generator's output
changes, the file is already patched, or anything else would run on the common
pool, the script prints what it found and exits 1 without writing. To update
it, compare the generator's new UniffiAsyncHelpers.java with the old texts.
"""
from __future__ import annotations

import contextlib
import os
import re
import sys
import tempfile
from pathlib import Path

DEFAULT_DIR = "bindings/java/src/main/java/tw/com/fugle/marketdata/generated"
JAVA_FILE = "UniffiAsyncHelpers.java"
# What runs on the common pool unless given an executor.
COMMON_POOL = re.compile(r"\b(?:runAsync|supplyAsync|commonPool)\(")

# (what it is, the generator's text, its replacement)
REPLACEMENTS = [
    (
        "imports",
        '''import java.util.concurrent.ExecutionException;
''',
        '''import java.util.concurrent.Callable;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.Executor;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.SynchronousQueue;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicLong;
''',
    ),
    (
        "handle map",
        '''    static final UniffiHandleMap<CompletableFuture<Byte>> uniffiContinuationHandleMap = new UniffiHandleMap<>();
''',
        '''    static final UniffiHandleMap<UniffiRustCall<?>> uniffiContinuationHandleMap = new UniffiHandleMap<>();
''',
    ),
    (
        "continuation callback",
        '''            uniffiContinuationHandleMap.remove(data).complete(pollResult);
''',
        '''            uniffiContinuationHandleMap.remove(data).woken(pollResult);
''',
    ),
    (
        "future class",
        '''    static class UniffiFreeingFuture<T> extends CompletableFuture<T> {
        private Consumer<Long> freeFunc;
        private long rustFuture;

        public UniffiFreeingFuture(long rustFuture, Consumer<Long> freeFunc) {
            this.freeFunc = freeFunc;
            this.rustFuture = rustFuture;
        }

        @Override
        public boolean cancel(boolean ignored) {
            boolean cancelled = super.cancel(ignored);
            if (cancelled) {
                freeFunc.accept(rustFuture);
            }
            return cancelled;
        }
    } 
''',
        '''    // Threads that poll the SDK's calls and take their results. A few, however
    // many calls: none of it waits. All are daemon threads: they do not keep the
    // JVM running.
    private static final int UNIFFI_POLLERS = 2;
    private static final BlockingQueue<Runnable> uniffiPolls = new LinkedBlockingQueue<>();
    private static volatile int uniffiPollers = 0;
    // Completes the calls, and so runs what the application chained to them. A
    // task gets a thread of its own whenever the others are busy, so an
    // application blocking one holds up no other call; idle threads end after
    // 10 seconds.
    private static final Executor uniffiCompletions = new ThreadPoolExecutor(
        0, Integer.MAX_VALUE, 10, TimeUnit.SECONDS, new SynchronousQueue<>(), UniffiAsyncHelpers::newThread);
    private static final AtomicLong uniffiThreadCount = new AtomicLong();

    // On the thread that makes a call, which gets the error if none can be
    // started. From then on, what Rust wakes always has a thread to run on.
    private static void startPollers() {
        if (uniffiPollers == UNIFFI_POLLERS) {
            return;
        }
        synchronized (uniffiPolls) {
            while (uniffiPollers < UNIFFI_POLLERS) {
                try {
                    newThread(UniffiAsyncHelpers::runPolls).start();
                } catch (Throwable e) {
                    if (uniffiPollers == 0) {
                        throw e;
                    }
                    return;
                }
                uniffiPollers++;
            }
        }
    }

    private static void runPolls() {
        while (true) {
            try {
                uniffiPolls.take().run();
            } catch (Throwable e) {
                // Each call reports its own.
            }
        }
    }

    private static Thread newThread(Runnable task) {
        // Inherits no thread locals or class loader from the thread that
        // happened to make the call.
        Thread thread = new Thread(
            null, task, "fugle-marketdata-async-" + uniffiThreadCount.incrementAndGet(), 0, false);
        thread.setDaemon(true);
        thread.setPriority(Thread.NORM_PRIORITY);
        thread.setContextClassLoader(UniffiAsyncHelpers.class.getClassLoader());
        return thread;
    }

    // A Rust call in progress. It holds no thread while it waits: Rust calls
    // `woken` when it can go on.
    static final class UniffiRustCall<T> extends CompletableFuture<T> {
        private final long rustFuture;
        private final PollingFunction pollFunc;
        private final Callable<T> completeFunc;
        private final Consumer<Long> freeFunc;
        // Guards every use of `rustFuture`, which must not follow its free.
        private final Object lock = new Object();
        private boolean freed = false;

        UniffiRustCall(long rustFuture, PollingFunction pollFunc, Callable<T> completeFunc, Consumer<Long> freeFunc) {
            this.rustFuture = rustFuture;
            this.pollFunc = pollFunc;
            this.completeFunc = completeFunc;
            this.freeFunc = freeFunc;
        }

        // The first poll runs on the calling thread, so calls start in the
        // order they are made.
        void start() {
            try {
                startPollers();
            } catch (Throwable e) {
                fail(e);
                return;
            }
            poll();
        }

        private void poll() {
            try {
                synchronized (lock) {
                    if (!freed) {
                        pollFunc.apply(
                            rustFuture,
                            UniffiRustFutureContinuationCallbackImpl.INSTANCE,
                            uniffiContinuationHandleMap.insert(this));
                    }
                }
            } catch (Throwable e) {
                fail(e);
            }
        }

        // Rust holds a lock that polling takes, so this must not poll itself.
        void woken(byte pollResult) {
            uniffiPolls.add(pollResult == UNIFFI_RUST_FUTURE_POLL_READY ? this::finish : this::poll);
        }

        private void finish() {
            T result;
            try {
                synchronized (lock) {
                    if (freed) {
                        return;
                    }
                    try {
                        result = completeFunc.call();
                    } finally {
                        free();
                    }
                }
            } catch (Throwable e) {
                settle(() -> completeExceptionally(e));
                return;
            }
            settle(() -> complete(result));
        }

        private void fail(Throwable e) {
            free();
            settle(() -> completeExceptionally(e));
        }

        // Completing runs what the application chained to it, so not on a
        // poller, which it could block.
        private void settle(Runnable completion) {
            try {
                uniffiCompletions.execute(completion);
            } catch (Throwable e) {
                // No thread could be started.
                completion.run();
            }
        }

        private void free() {
            synchronized (lock) {
                if (!freed) {
                    freed = true;
                    freeFunc.accept(rustFuture);
                }
            }
        }

        @Override
        public boolean cancel(boolean ignored) {
            boolean cancelled = super.cancel(ignored);
            if (cancelled) {
                free();
            }
            return cancelled;
        }
    }
''',
    ),
    (
        "call functions",
        '''    static <T, F, E extends Exception> CompletableFuture<T> uniffiRustCallAsync(
        long rustFuture,
        PollingFunction pollFunc,
        BiFunction<Long, UniffiRustCallStatus, F> completeFunc,
        Consumer<Long> freeFunc,
        Function<F, T> liftFunc,
        UniffiRustCallStatusErrorHandler<E> errorHandler
    ){
        CompletableFuture<T> future = new UniffiFreeingFuture<>(rustFuture, freeFunc);

        CompletableFuture.runAsync(() -> {
            try {
                byte pollResult;
                do {
                    pollResult = poll(rustFuture, pollFunc);
                } while (pollResult != UNIFFI_RUST_FUTURE_POLL_READY);

                if (!future.isCancelled()) {
                    F result = UniffiHelpers.uniffiRustCallWithError(errorHandler, status -> {
                        return completeFunc.apply(rustFuture, status);
                    });
                    T liftedResult = liftFunc.apply(result);
                    future.complete(liftedResult);
                }
            } catch (Exception e) {
                future.completeExceptionally(e);
            } finally {
                if (!future.isCancelled()) {
                    freeFunc.accept(rustFuture);
                }
            }
        });

        return future;
    }

    
    // overload specifically for Void cases, which aren't within the Object type.
    // This is only necessary because of Java's lack of proper Any/Unit
    static <E extends Exception> CompletableFuture<Void> uniffiRustCallAsync(
        long rustFuture,
        PollingFunction pollFunc,
        BiConsumer<Long, UniffiRustCallStatus> completeFunc,
        Consumer<Long> freeFunc,
        Runnable liftFunc,
        UniffiRustCallStatusErrorHandler<E> errorHandler
    ){
        CompletableFuture<Void> future = new UniffiFreeingFuture<>(rustFuture, freeFunc);
        
        CompletableFuture.runAsync(() -> {
            try {
                byte pollResult;
                do {
                    pollResult = poll(rustFuture, pollFunc);
                } while (pollResult != UNIFFI_RUST_FUTURE_POLL_READY);

                // even though the outer `future` has been cancelled, this inner `runAsync` is unsupervised
                // and keeps running. When it calls `completeFunc` after being cancelled, it's status is `SUCCESS`
                // (assuming the Rust part succeeded), and the function being called can lead to a core dump.
                // Guarding with `isCancelled` here makes everything work, but feels like a cludge.
                if (!future.isCancelled()) {
                    UniffiHelpers.uniffiRustCallWithError(errorHandler, status -> {
                        completeFunc.accept(rustFuture, status);
                    });
                    future.complete(null);
                }
            } catch (Throwable e) {
                future.completeExceptionally(e);
            } finally {
                if (!future.isCancelled()) {
                    freeFunc.accept(rustFuture);
                }
            }
        });

        return future;
    }
    
    private static byte poll(long rustFuture, PollingFunction pollFunc) throws InterruptedException, ExecutionException {
        CompletableFuture<Byte> pollFuture = new CompletableFuture<>();
        var handle = uniffiContinuationHandleMap.insert(pollFuture);
        pollFunc.apply(rustFuture, UniffiRustFutureContinuationCallbackImpl.INSTANCE, handle);
        do {} while (!pollFuture.isDone()); // removing this makes futures not cancel (sometimes)
        return pollFuture.get();
    }
''',
        '''    static <T, F, E extends Exception> CompletableFuture<T> uniffiRustCallAsync(
        long rustFuture,
        PollingFunction pollFunc,
        BiFunction<Long, UniffiRustCallStatus, F> completeFunc,
        Consumer<Long> freeFunc,
        Function<F, T> liftFunc,
        UniffiRustCallStatusErrorHandler<E> errorHandler
    ){
        UniffiRustCall<T> call = new UniffiRustCall<>(rustFuture, pollFunc, () -> {
            F result = UniffiHelpers.uniffiRustCallWithError(errorHandler, status -> {
                return completeFunc.apply(rustFuture, status);
            });
            return liftFunc.apply(result);
        }, freeFunc);
        call.start();
        return call;
    }

    // overload specifically for Void cases, which aren't within the Object type.
    // This is only necessary because of Java's lack of proper Any/Unit
    static <E extends Exception> CompletableFuture<Void> uniffiRustCallAsync(
        long rustFuture,
        PollingFunction pollFunc,
        BiConsumer<Long, UniffiRustCallStatus> completeFunc,
        Consumer<Long> freeFunc,
        Runnable liftFunc,
        UniffiRustCallStatusErrorHandler<E> errorHandler
    ){
        UniffiRustCall<Void> call = new UniffiRustCall<>(rustFuture, pollFunc, () -> {
            UniffiHelpers.uniffiRustCallWithError(errorHandler, status -> {
                completeFunc.accept(rustFuture, status);
            });
            return null;
        }, freeFunc);
        call.start();
        return call;
    }
''',
    ),
]


def patch(text: str) -> tuple[str, list[str]]:
    """Returns (patched text, errors)."""
    errors = []
    for name, old, new in REPLACEMENTS:
        found = text.count(old)
        if found != 1:
            errors.append(f"{name}: expected the generator's text once, found {found} (already patched?)")
        text = text.replace(old, new)
    return text, errors


def write_atomically(path: Path, text: str) -> None:
    fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.", suffix=".tmp")
    try:
        with os.fdopen(fd, "w", encoding="utf-8", newline="") as f:
            f.write(text)
        os.chmod(tmp, path.stat().st_mode & 0o7777)
        os.replace(tmp, path)
    finally:
        with contextlib.suppress(FileNotFoundError):
            os.unlink(tmp)


def main(argv: list[str]) -> int:
    if len(argv) > 2:
        print(f"usage: {argv[0]} [DIR]", file=sys.stderr)
        return 2
    directory = Path(argv[1] if len(argv) == 2 else DEFAULT_DIR)
    path = directory / JAVA_FILE
    with path.open(encoding="utf-8", newline="") as f:
        text, errors = patch(f.read())
    for other in sorted(directory.glob("*.java")):
        source = text if other == path else other.read_text(encoding="utf-8")
        if match := COMMON_POOL.search(source):
            errors.append(f"{other.name}: `{match[0]}` runs on the common pool")
    if errors:
        print(f"patch-java-bindings: {path} left unchanged:", file=sys.stderr)
        for e in errors:
            print(f"  {e}", file=sys.stderr)
        return 1
    write_atomically(path, text)
    print(f"patch-java-bindings: made the async calls of {path} hold no thread while they wait")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
