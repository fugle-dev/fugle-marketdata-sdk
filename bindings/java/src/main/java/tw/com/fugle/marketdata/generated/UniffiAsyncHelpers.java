package tw.com.fugle.marketdata.generated;


import java.util.concurrent.CompletableFuture;
import java.util.concurrent.Callable;
import java.util.concurrent.Executor;
import java.util.concurrent.SynchronousQueue;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicLong;
import java.util.function.BiConsumer;
import java.util.function.BiFunction;
import java.util.function.Consumer;
import java.util.function.Function;
import java.util.function.Supplier;

public final class UniffiAsyncHelpers {
    // Async return type handlers
    static final byte UNIFFI_RUST_FUTURE_POLL_READY = (byte) 0;
    static final byte UNIFFI_RUST_FUTURE_POLL_MAYBE_READY = (byte) 1;
    static final UniffiHandleMap<UniffiRustCall<?>> uniffiContinuationHandleMap = new UniffiHandleMap<>();
    static final UniffiHandleMap<CancelableForeignFuture> uniffiForeignFutureHandleMap = new UniffiHandleMap<>();

    // FFI type for Rust future continuations
    enum UniffiRustFutureContinuationCallbackImpl implements UniffiRustFutureContinuationCallback {
        INSTANCE;

        @Override
        public void callback(long data, byte pollResult) {
            uniffiContinuationHandleMap.remove(data).woken(pollResult);
        }
    }

    @FunctionalInterface
    interface PollingFunction {
        void apply(long rustFuture, UniffiRustFutureContinuationCallback callback, long continuationHandle);
    }
    
    // Runs the polls and completions of the SDK's calls, and so what the
    // application chained to them. A task gets a thread of its own whenever the
    // others are busy, so an application blocking one holds up no other call;
    // idle threads end after 10 seconds. Daemon threads: they do not keep the
    // JVM running.
    private static final Executor uniffiExecutor = new ThreadPoolExecutor(
        0, Integer.MAX_VALUE, 10, TimeUnit.SECONDS, new SynchronousQueue<>(), UniffiAsyncHelpers::newThread);
    private static final AtomicLong uniffiThreadCount = new AtomicLong();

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
        void poll() {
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
            try {
                uniffiExecutor.execute(pollResult == UNIFFI_RUST_FUTURE_POLL_READY ? this::finish : this::poll);
            } catch (Throwable e) {
                // No thread could be started. Not freed: that takes the lock too.
                completeExceptionally(e);
            }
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
                completeExceptionally(e);
                return;
            }
            // Outside the lock: this runs what the application chained to it.
            complete(result);
        }

        private void fail(Throwable e) {
            free();
            completeExceptionally(e);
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

    // helper so both the Java completable future and the job that handles it finishing and reports to Rust can be
    // retrieved (and potentially cancelled) by handle. This allows our FreeImpl to be a parameterless singleton,
    // preventing #19, which was caused by our FreeImpls being GCd before Rust called back into them.
    static class CancelableForeignFuture {
        private CompletableFuture<?> childFuture;
        private CompletableFuture<Void> childFutureHandler;

        CancelableForeignFuture(CompletableFuture<?> childFuture, CompletableFuture<Void> childFutureHandler) {
            this.childFuture = childFuture;
            this.childFutureHandler = childFutureHandler;
        }

        public void cancel() {
            var successfullyCancelled = this.childFutureHandler.cancel(true);
            if(successfullyCancelled) {
                childFuture.cancel(true);
            }
        }
    }

    static <T, F, E extends Exception> CompletableFuture<T> uniffiRustCallAsync(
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
        call.poll();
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
        call.poll();
        return call;
    }
}



// Public interface members begin here.


