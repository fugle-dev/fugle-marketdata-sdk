package tw.com.fugle.marketdata;

import tw.com.fugle.marketdata.generated.*;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.Timeout;
import static org.junit.jupiter.api.Assertions.*;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.concurrent.CancellationException;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.ForkJoinPool;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * Async calls that wait hold no thread, of {@code ForkJoinPool.commonPool()}
 * or of the SDK, so they cannot keep a {@code disconnect()} from running
 * (#468).
 */
@Timeout(value = 60, threadMode = Timeout.ThreadMode.SEPARATE_THREAD)
public class WaitingCallsTest {

    /** More than the common pool has threads. */
    private static final int MANY = ForkJoinPool.commonPool().getParallelism() + 5;
    private static final String AUTHENTICATED = "{\"event\":\"authenticated\",\"data\":{}}";
    private static final Pattern STATE = Pattern.compile("\"state\":(\"[^\"]*\")");

    /** Acks auth; every later frame waits for {@code gate}, then a ping gets its pong. */
    private static LoopbackWsServer gatedServer(CountDownLatch gate) throws Exception {
        return new LoopbackWsServer(text -> {
            if (text.contains("\"event\":\"auth\"")) {
                return List.of(AUTHENTICATED);
            }
            await(gate);
            Matcher state = STATE.matcher(text);
            return text.contains("\"event\":\"ping\"") && state.find()
                    ? List.of("{\"event\":\"pong\",\"data\":{\"state\":" + state.group(1) + "}}")
                    : List.of();
        });
    }

    private static FugleWebSocketClient connect(LoopbackWsServer server) throws Exception {
        FugleWebSocketClient client = FugleWebSocketClient.builder()
                .apiKey("the-key").stock().baseUrl(server.url()).build();
        client.connect().get(10, TimeUnit.SECONDS);
        return client;
    }

    /**
     * More calls than the common pool has threads, all waiting for room in the
     * outbound queue. The server must have stopped reading: this fills the
     * socket buffers, whose size is up to the system (several MB on Linux),
     * then the queue, until no call has gone through for a second.
     */
    static List<CompletableFuture<Void>> manyWaitingCalls(FugleWebSocketClient client) throws Exception {
        String large = "x".repeat(1_000_000);
        List<CompletableFuture<Void>> waiting = new ArrayList<>();
        do {
            while (waiting.size() < MANY) {
                waiting.add(client.ping(large));
            }
            Thread.sleep(waiting.stream().anyMatch(CompletableFuture::isDone) ? 10 : 1000);
        } while (waiting.removeIf(CompletableFuture::isDone));
        return waiting;
    }

    /**
     * Every call ends once the connection is gone. Most fail with 2001; a few
     * may succeed, because a ping is done when it is queued, and the queue can
     * make room for it while the connection is closing.
     */
    static void assertAllEnd(List<CompletableFuture<Void>> calls) throws Exception {
        int failed = 0;
        for (CompletableFuture<Void> call : calls) {
            try {
                call.get(5, TimeUnit.SECONDS);
            } catch (ExecutionException e) {
                assertEquals(2001, assertInstanceOf(FugleException.class, e.getCause()).getCode());
                failed++;
            }
        }
        assertTrue(failed > 0, "every call succeeded");
    }

    @Test
    void disconnectReturnsWhileManyCallsWait() throws Exception {
        NativeLibrary.assumeAvailable();

        CountDownLatch gate = new CountDownLatch(1);
        try (LoopbackWsServer server = gatedServer(gate); FugleWebSocketClient client = connect(server)) {
            List<CompletableFuture<Void>> waiting = manyWaitingCalls(client);

            assertEquals(1, CompletableFuture.supplyAsync(() -> 1).get(5, TimeUnit.SECONDS),
                    "the waiting calls hold the application's common pool");
            client.disconnect().get(10, TimeUnit.SECONDS);
            assertTrue(client.isClosed());
            assertAllEnd(waiting);
        } finally {
            gate.countDown();
        }
    }

    @Test
    void callsCompleteWhileTheCommonPoolIsBusy() throws Exception {
        NativeLibrary.assumeAvailable();

        CountDownLatch busy = new CountDownLatch(1);
        try (LoopbackWsServer server = gatedServer(new CountDownLatch(0)); FugleWebSocketClient client = connect(server)) {
            for (int i = 0; i < MANY; i++) {
                CompletableFuture.runAsync(() -> await(busy));
            }
            client.measureLatency().get(5, TimeUnit.SECONDS);
            client.disconnect().get(5, TimeUnit.SECONDS);
        } finally {
            busy.countDown();
        }
    }

    @Test
    void slowContinuationsHoldUpNoOtherCall() throws Exception {
        NativeLibrary.assumeAvailable();

        CountDownLatch gate = new CountDownLatch(1);
        CountDownLatch slow = new CountDownLatch(1);
        CountDownLatch running = new CountDownLatch(MANY);
        List<Thread> threads = Collections.synchronizedList(new ArrayList<>());
        try (LoopbackWsServer server = gatedServer(gate); FugleWebSocketClient client = connect(server)) {
            List<CompletableFuture<Double>> results = new ArrayList<>();
            for (int i = 0; i < MANY; i++) {
                results.add(client.measureLatency(30_000L).thenApply(ms -> {
                    threads.add(Thread.currentThread());
                    running.countDown();
                    await(slow);
                    return ms;
                }));
            }
            // Answered only now, so no continuation runs on this thread.
            gate.countDown();
            assertTrue(running.await(10, TimeUnit.SECONDS),
                    () -> running.getCount() + " calls wait for another call's continuation");
            client.measureLatency().get(5, TimeUnit.SECONDS);
            client.disconnect().get(5, TimeUnit.SECONDS);

            // They must not keep the JVM running.
            assertTrue(threads.stream().allMatch(Thread::isDaemon), threads::toString);
            slow.countDown();
            for (CompletableFuture<Double> result : results) {
                result.get(5, TimeUnit.SECONDS);
            }
        } finally {
            gate.countDown();
            slow.countDown();
        }
    }

    /** Calls that end together do not each take a thread. */
    @Test
    void manyCallsEndingTogetherTakeFewThreads() throws Exception {
        NativeLibrary.assumeAvailable();

        CountDownLatch gate = new CountDownLatch(1);
        try (LoopbackWsServer server = gatedServer(gate); FugleWebSocketClient client = connect(server)) {
            List<CompletableFuture<Double>> waiting = new ArrayList<>();
            for (int i = 0; i < 5000; i++) {
                waiting.add(client.measureLatency(30_000L));
            }
            AtomicInteger peak = new AtomicInteger();
            AtomicBoolean stop = new AtomicBoolean();
            Thread sampler = new Thread(() -> {
                while (!stop.get()) {
                    peak.accumulateAndGet(sdkThreads(), Math::max);
                }
            });
            sampler.setDaemon(true);
            sampler.start();
            client.disconnect().get(10, TimeUnit.SECONDS);
            for (CompletableFuture<Double> call : waiting) {
                assertThrows(ExecutionException.class, () -> call.get(10, TimeUnit.SECONDS));
            }
            stop.set(true);
            sampler.join();
            System.out.println("peak SDK threads: " + peak);
            assertTrue(peak.get() < 200, peak + " threads");
        } finally {
            gate.countDown();
        }
    }

    private static int sdkThreads() {
        Thread[] threads = new Thread[10_000];
        int count = Thread.enumerate(threads);
        int sdk = 0;
        for (int i = 0; i < count; i++) {
            if (threads[i].getName().startsWith("fugle-marketdata-async-")) sdk++;
        }
        return sdk;
    }

    @Test
    void cancelledCallLeavesTheOthersRunning() throws Exception {
        NativeLibrary.assumeAvailable();

        CountDownLatch gate = new CountDownLatch(1);
        try (LoopbackWsServer server = gatedServer(gate); WebSocketClient client = generatedClient(server, new Listener())) {
            client.connect().get(10, TimeUnit.SECONDS);
            CompletableFuture<Double> cancelled = client.measureLatency(30_000L);
            CompletableFuture<Double> kept = client.measureLatency(30_000L);

            assertTrue(cancelled.cancel(true));
            assertTrue(cancelled.isCancelled());
            assertThrows(CancellationException.class, () -> cancelled.get(1, TimeUnit.SECONDS));

            gate.countDown();
            kept.get(5, TimeUnit.SECONDS);
            assertFalse(kept.cancel(true), "a completed call was cancelled");

            // Cancels that race the pong.
            for (int i = 0; i < 300; i++) {
                CompletableFuture<Double> raced = client.measureLatency(30_000L);
                Thread.sleep(0, (i % 30) * 10_000);
                boolean won = raced.cancel(true);
                assertEquals(won, raced.isCancelled());
                assertTrue(raced.isDone());
            }
            client.disconnect().get(5, TimeUnit.SECONDS);
        } finally {
            gate.countDown();
        }
    }

    /** The first poll runs on the calling thread, so the SDK sees the listener's. */
    @Test
    void generatedDisconnectFromAListenerMethodDoesNotWaitForItself() throws Exception {
        NativeLibrary.assumeAvailable();

        AtomicReference<WebSocketClient> self = new AtomicReference<>();
        CompletableFuture<Void> fromCallback = new CompletableFuture<>();
        Listener listener = new Listener() {
            @Override
            public void onAuthenticated(String dataJson) {
                try {
                    self.get().disconnect().get(5, TimeUnit.SECONDS);
                    fromCallback.complete(null);
                } catch (Exception e) {
                    fromCallback.completeExceptionally(e);
                }
            }
        };
        try (LoopbackWsServer server = gatedServer(new CountDownLatch(0));
             WebSocketClient client = generatedClient(server, listener)) {
            self.set(client);
            client.connect().exceptionally(e -> null).get(10, TimeUnit.SECONDS);
            fromCallback.get(10, TimeUnit.SECONDS);
        }
    }

    private static WebSocketClient generatedClient(LoopbackWsServer server, WebSocketListener listener) throws Exception {
        return WebSocketClient.newWithCredentials(new CredentialsRecord("the-key", null, null), listener,
                WebSocketEndpoint.STOCK, server.url(), null, null, null, null, null, null);
    }

    private static void await(CountDownLatch latch) {
        try {
            latch.await();
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }

    /** Ignores every event. */
    private static class Listener implements WebSocketListener {
        @Override public void onConnected() {}
        @Override public void onAuthenticated(String dataJson) {}
        @Override public void onUnauthenticated(String dataJson) {}
        @Override public void onDisconnected(Boolean willReconnect) {}
        @Override public void onMessage(StreamMessage message) {}
        @Override public void onError(ErrorInfo error) {}
        @Override public void onReconnecting(Integer attempt) {}
        @Override public void onReconnectFailed(Integer attempts) {}
        @Override public void onMessagesDropped(Long count) {}
    }
}
