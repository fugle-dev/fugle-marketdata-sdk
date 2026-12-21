package tw.com.fugle.marketdata;

import tw.com.fugle.marketdata.generated.*;
import org.junit.jupiter.api.*;
import static org.junit.jupiter.api.Assertions.*;

import java.io.IOException;
import java.util.List;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;
import java.util.stream.IntStream;

/**
 * {@link MessageOverflow#DROP_OLDEST} with a slow listener (#336): the
 * messages in the middle of a burst are dropped, and the last one still arrives.
 */
public class DropOldestTest {

    private static final int BURST = 300;

    /** Listener whose onMessage is slower than the server sends. */
    private static final class SlowListener implements WebSocketListener {
        final AtomicReference<String> lastData = new AtomicReference<>();

        @Override public void onConnected() {}
        @Override public void onAuthenticated(String dataJson) {}
        @Override public void onUnauthenticated(String dataJson) {}
        @Override public void onDisconnected(Boolean willReconnect) {}
        @Override public void onMessage(StreamMessage message) {
            if (!"data".equals(message.event())) {
                return;
            }
            try {
                Thread.sleep(5);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
            lastData.set(message.dataJson());
        }
        @Override public void onError(ErrorInfo error) {}
        @Override public void onReconnecting(Integer attempt) {}
        @Override public void onReconnectFailed(Integer attempts) {}
        @Override public void onMessagesDropped(Long count) {}
    }

    @Test
    @DisplayName("DROP_OLDEST keeps the latest message for a slow listener")
    void slowListenerEndsOnTheLastFrame() throws Exception {
        NativeLibrary.assumeAvailable();

        String lastFrameData = "{\"i\":" + (BURST - 1) + "}";
        SlowListener listener = new SlowListener();
        try (LoopbackWsServer server = burstServer();
             FugleWebSocketClient client = FugleWebSocketClient.builder()
                     .apiKey("test-key")
                     .stock()
                     .baseUrl(server.url())
                     .listener(listener)
                     .messageBuffer(4)
                     .messageOverflow(MessageOverflow.DROP_OLDEST)
                     .build()) {
            client.connect().get(10, TimeUnit.SECONDS);
            client.subscribe("trades", "2330").get(10, TimeUnit.SECONDS);

            long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(30);
            while (!lastFrameData.equals(listener.lastData.get())) {
                assertTrue(System.nanoTime() < deadline,
                        "the last frame never reached the listener; last seen " + listener.lastData.get());
                Thread.sleep(20);
            }
            assertTrue(client.messagesDroppedTotal() > 0,
                    "a slow listener with a queue of 4 must drop messages");
            client.disconnect().get(10, TimeUnit.SECONDS);
        }
    }

    /** Acks {@code auth} and answers {@code subscribe} with {@link #BURST} data frames. */
    private static LoopbackWsServer burstServer() throws IOException {
        return new LoopbackWsServer(text -> {
            if (text.contains("\"auth\"")) {
                return List.of("{\"event\":\"authenticated\",\"data\":{}}");
            }
            if (text.contains("\"subscribe\"")) {
                return IntStream.range(0, BURST)
                        .mapToObj(i -> "{\"event\":\"data\",\"data\":{\"i\":" + i + "},\"channel\":\"trades\"}")
                        .toList();
            }
            return List.of();
        });
    }
}
