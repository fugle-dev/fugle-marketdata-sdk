package tw.com.fugle.marketdata;

import tw.com.fugle.marketdata.generated.*;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.Timeout;
import static org.junit.jupiter.api.Assertions.*;

import java.lang.ref.WeakReference;
import java.util.Collections;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.CyclicBarrier;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;

/** {@code close()} ends the connection, without waiting for it to end (#451). */
@Timeout(value = 60, threadMode = Timeout.ThreadMode.SEPARATE_THREAD)
public class WebSocketCloseTest {

    @BeforeEach
    void nativeLibrary() {
        NativeLibrary.assumeAvailable();
    }

    @Test
    void closeEndsTheConnectionAndReportsItOnce() throws Exception {
        Recorder listener = new Recorder();
        try (LoopbackWsServer server = authAckingServer()) {
            FugleWebSocketClient client = connected(server, listener);

            client.close();

            assertTrue(server.awaitClientsGone(5000), "the connection is still open");
            assertTrue(listener.ended.await(5, TimeUnit.SECONDS), "onDisconnected never ran");
            client.close();
            Thread.sleep(100);
            assertEquals(List.of("connected", "authenticated", "disconnected(false)"), listener.events);

            assertThrows(IllegalStateException.class, client::connect);
            assertThrows(IllegalStateException.class, client::disconnect);
            assertThrows(FugleException.class, client::lastDisconnect);
        }
    }

    @Test
    void closeAfterDisconnectOrBeforeConnectDoesNothing() throws Exception {
        Recorder listener = new Recorder();
        try (LoopbackWsServer server = authAckingServer()) {
            client(server, listener).close();
            assertEquals(List.of(), listener.events);

            FugleWebSocketClient client = connected(server, listener);
            client.disconnect().get(10, TimeUnit.SECONDS);
            client.close();
            Thread.sleep(100);
            assertEquals(List.of("connected", "authenticated", "disconnected(false)"), listener.events);
        }
    }

    @Test
    void closeDoesNotWaitForAServerThatDoesNotAnswer() throws Exception {
        try (LoopbackWsServer server = authAckingServer()) {
            server.ignoreClose();
            FugleWebSocketClient client = connected(server, new Recorder());

            long start = System.nanoTime();
            client.close();
            assertTrue(System.nanoTime() - start < 2_000_000_000L, "close() waited for the server");
            assertTrue(server.awaitClientsGone(10_000), "the connection is still open");
        }
    }

    @Test
    void closeEndsAPullModeConnection() throws Exception {
        try (LoopbackWsServer server = authAckingServer()) {
            connected(server, null).close();
            assertTrue(server.awaitClientsGone(5000), "the connection is still open");
        }
    }

    @Test
    void closeAbortsAConnectBeingAuthenticated() throws Exception {
        CountDownLatch auth = new CountDownLatch(1);
        try (LoopbackWsServer server = new LoopbackWsServer(text -> {
            auth.countDown();
            return List.of();
        })) {
            FugleWebSocketClient client = client(server, new Recorder());
            CompletableFuture<Void> connect = client.connect();
            assertTrue(auth.await(5, TimeUnit.SECONDS));

            client.close();

            ExecutionException e = assertThrows(ExecutionException.class, () -> connect.get(5, TimeUnit.SECONDS));
            assertEquals(2010, FugleException.unwrap(e).getCode());
            assertTrue(server.awaitClientsGone(5000), "the connection is still open");
        }
    }

    @Test
    void closeEndsAnAutomaticReconnect() throws Exception {
        Recorder listener = new Recorder();
        try (LoopbackWsServer server = authAckingServer()) {
            FugleWebSocketClient client = FugleWebSocketClient.builder().apiKey("the-key").stock()
                    .baseUrl(server.url()).listener(listener)
                    .reconnect(ReconnectOptions.builder().initialDelayMs(500L).build()).build();
            client.connect().get(10, TimeUnit.SECONDS);
            server.dropConnections();
            assertTrue(listener.reconnecting.await(5, TimeUnit.SECONDS));

            client.close();

            assertTrue(listener.ended.await(5, TimeUnit.SECONDS), "the reconnect was not given up");
            int accepted = server.accepted();
            Thread.sleep(1500);
            assertEquals(accepted, server.accepted(), "reconnected after close()");
            assertTrue(server.awaitClientsGone(1000), "the connection is still open");
        }
    }

    @Test
    void closeFromAListenerMethodReturns() throws Exception {
        AtomicReference<FugleWebSocketClient> self = new AtomicReference<>();
        Recorder listener = new Recorder() {
            @Override
            public void onAuthenticated(String dataJson) {
                self.get().close();
                events.add("closed");
            }
        };
        try (LoopbackWsServer server = authAckingServer()) {
            self.set(client(server, listener));
            self.get().connect().exceptionally(e -> null).get(10, TimeUnit.SECONDS);

            assertTrue(listener.ended.await(5, TimeUnit.SECONDS));
            assertEquals(List.of("connected", "closed", "disconnected(false)"), listener.events);
            assertTrue(server.awaitClientsGone(5000), "the connection is still open");
        }
    }

    /** A listener that reconnects by itself does not bring a closed client back. */
    @Test
    void connectFromTheOnDisconnectedOfCloseThrows() throws Exception {
        AtomicReference<FugleWebSocketClient> self = new AtomicReference<>();
        CompletableFuture<Void> reconnect = new CompletableFuture<>();
        Recorder listener = new Recorder() {
            @Override
            public void onDisconnected(Boolean willReconnect) {
                try {
                    self.get().connect();
                    reconnect.complete(null);
                } catch (Throwable e) {
                    reconnect.completeExceptionally(e);
                }
            }
        };
        try (LoopbackWsServer server = authAckingServer()) {
            self.set(connected(server, listener));

            self.get().close();

            ExecutionException e = assertThrows(ExecutionException.class, () -> reconnect.get(5, TimeUnit.SECONDS));
            assertInstanceOf(IllegalStateException.class, e.getCause());
            Thread.sleep(500);
            assertEquals(1, server.accepted(), "connected again after close()");
            assertTrue(server.awaitClientsGone(5000), "the connection is still open");
        }
    }

    /** The same while other threads are inside calls on the client. */
    @Test
    void noCallGoesThroughAfterCloseWhileOtherThreadsUseTheClient() throws Exception {
        AtomicReference<FugleWebSocketClient> current = new AtomicReference<>();
        AtomicBoolean stop = new AtomicBoolean();
        try (LoopbackWsServer server = authAckingServer()) {
            for (int i = 0; i < 4; i++) {
                Thread poller = new Thread(() -> {
                    while (!stop.get()) {
                        FugleWebSocketClient client = current.get();
                        try {
                            if (client != null) client.isConnected();
                        } catch (FugleException e) {
                            // closed
                        }
                    }
                });
                poller.setDaemon(true);
                poller.start();
            }
            for (int round = 0; round < 25; round++) {
                List<String> wentThrough = new CopyOnWriteArrayList<>();
                Recorder listener = new Recorder() {
                    @Override
                    public void onDisconnected(Boolean willReconnect) {
                        FugleWebSocketClient client = current.get();
                        Map<String, Runnable> calls = Map.of(
                                "connect", client::connect,
                                "disconnect", client::disconnect,
                                "subscribe", () -> client.subscribe("trades", "2330"),
                                "unsubscribe", () -> client.unsubscribe("trades", "2330"),
                                "ping", () -> client.ping("state"));
                        calls.forEach((name, call) -> {
                            try {
                                call.run();
                                wentThrough.add(name);
                            } catch (IllegalStateException e) {
                                // closed
                            }
                        });
                        super.onDisconnected(willReconnect);
                    }
                };
                FugleWebSocketClient client = connected(server, listener);
                current.set(client);
                client.close();
                assertTrue(listener.ended.await(5, TimeUnit.SECONDS));
                assertEquals(List.of(), wentThrough, "went through after close(), round " + round);
            }
            Thread.sleep(500);
            assertEquals(25, server.accepted(), "connected again after close()");
            assertTrue(server.awaitClientsGone(5000), "a connection is still open");
        } finally {
            stop.set(true);
        }
    }

    /** A UI thread that closes, and whose onDisconnected waits for that thread. */
    @Test
    void closeDoesNotWaitForTheListener() throws Exception {
        ExecutorService ui = Executors.newSingleThreadExecutor();
        CompletableFuture<Void> invoked = new CompletableFuture<>();
        Recorder listener = new Recorder() {
            @Override
            public void onDisconnected(Boolean willReconnect) {
                try {
                    ui.submit(() -> {}).get(5, TimeUnit.SECONDS);
                    invoked.complete(null);
                } catch (Exception e) {
                    invoked.completeExceptionally(e);
                }
            }
        };
        try (LoopbackWsServer server = authAckingServer()) {
            FugleWebSocketClient client = connected(server, listener);
            ui.submit(client::close).get(5, TimeUnit.SECONDS);
            invoked.get(10, TimeUnit.SECONDS);
        } finally {
            ui.shutdownNow();
        }
    }

    @Test
    void closeEndsTheConnectionWhileManyCallsWait() throws Exception {
        CountDownLatch gate = new CountDownLatch(1);
        Recorder listener = new Recorder();
        try (LoopbackWsServer server = new LoopbackWsServer(text -> {
            if (text.contains("\"event\":\"auth\"")) {
                return List.of(AUTHENTICATED);
            }
            await(gate);
            return List.of();
        })) {
            FugleWebSocketClient client = connected(server, listener);
            List<CompletableFuture<Void>> waiting = WaitingCallsTest.manyWaitingCalls(client);

            long start = System.nanoTime();
            client.close();
            assertTrue(System.nanoTime() - start < 2_000_000_000L, "close() waited");
            assertTrue(listener.ended.await(10, TimeUnit.SECONDS), "the connection is still open");
            for (CompletableFuture<Void> call : waiting) {
                assertThrows(ExecutionException.class, () -> call.get(5, TimeUnit.SECONDS));
            }
            gate.countDown();
            assertTrue(server.awaitClientsGone(5000), "the connection is still open");
        } finally {
            gate.countDown();
        }
    }

    /** Whichever of the two is first, no connection is left. */
    @Test
    void closeRacingConnectOrDisconnectLeavesNoConnection() throws Exception {
        ExecutorService other = Executors.newSingleThreadExecutor();
        try (LoopbackWsServer server = authAckingServer()) {
            for (int i = 0; i < 300; i++) {
                boolean connecting = i % 3 != 0;
                Recorder listener = new Recorder();
                FugleWebSocketClient client = connecting ? client(server, listener) : connected(server, listener);
                CyclicBarrier start = new CyclicBarrier(2);
                var call = other.submit(() -> {
                    start.await();
                    try {
                        (connecting ? client.connect() : client.disconnect()).get(10, TimeUnit.SECONDS);
                    } catch (IllegalStateException | ExecutionException e) {
                        // closed first
                    }
                    return null;
                });
                start.await();
                Thread.sleep(0, i % 60 * 10_000);
                client.close();
                call.get(15, TimeUnit.SECONDS);
                assertTrue(server.awaitClientsGone(5000), "round " + i + ": a connection is still open");
                assertTrue(Collections.frequency(listener.events, "disconnected(false)") <= 1, listener.events::toString);
            }
            // One the server had not accepted yet when its round was checked.
            Thread.sleep(500);
            assertTrue(server.awaitClientsGone(5000), "a connection is still open");
        } finally {
            other.shutdownNow();
        }
    }

    @Test
    void aClientOnlyGarbageCollectedKeepsItsConnection() throws Exception {
        Recorder listener = new Recorder();
        try (LoopbackWsServer server = authAckingServer()) {
            WeakReference<FugleWebSocketClient> client = new WeakReference<>(connected(server, listener));
            for (int i = 0; i < 50 && client.get() != null; i++) {
                System.gc();
                Thread.sleep(50);
            }
            assertNull(client.get(), "not collected");
            assertFalse(server.awaitClientsGone(500), "the connection was closed");
            assertEquals(List.of("connected", "authenticated"), listener.events);
        }
    }

    private static final String AUTHENTICATED = "{\"event\":\"authenticated\",\"data\":{}}";

    private static LoopbackWsServer authAckingServer() throws Exception {
        return new LoopbackWsServer(text -> text.contains("\"event\":\"auth\"") ? List.of(AUTHENTICATED) : List.of());
    }

    /** In pull mode if {@code listener} is null. */
    private static FugleWebSocketClient client(LoopbackWsServer server, WebSocketListener listener) {
        return FugleWebSocketClient.builder().apiKey("the-key").stock().baseUrl(server.url()).listener(listener).build();
    }

    private static FugleWebSocketClient connected(LoopbackWsServer server, WebSocketListener listener) throws Exception {
        FugleWebSocketClient client = client(server, listener);
        client.connect().get(10, TimeUnit.SECONDS);
        return client;
    }

    private static void await(CountDownLatch latch) {
        try {
            latch.await();
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }

    private static class Recorder implements WebSocketListener {
        final List<String> events = new CopyOnWriteArrayList<>();
        final CountDownLatch reconnecting = new CountDownLatch(1);
        /** The last event has come. */
        final CountDownLatch ended = new CountDownLatch(1);

        @Override public void onConnected() { events.add("connected"); }
        @Override public void onAuthenticated(String dataJson) { events.add("authenticated"); }
        @Override public void onUnauthenticated(String dataJson) {}
        @Override public void onDisconnected(Boolean willReconnect) {
            events.add("disconnected(" + willReconnect + ")");
            if (!willReconnect) {
                ended.countDown();
            }
        }
        @Override public void onMessage(StreamMessage message) {}
        @Override public void onError(ErrorInfo error) { events.add("error " + error.code()); }
        @Override public void onReconnecting(Integer attempt) { reconnecting.countDown(); }
        @Override public void onReconnectFailed(Integer attempts) {}
        @Override public void onMessagesDropped(Long count) {}
    }
}
