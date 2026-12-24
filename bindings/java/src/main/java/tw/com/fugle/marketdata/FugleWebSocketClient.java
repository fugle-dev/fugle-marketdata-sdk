package tw.com.fugle.marketdata;

import tw.com.fugle.marketdata.generated.*;

import java.util.Collections;
import java.util.List;
import java.util.concurrent.*;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;
import java.util.logging.Level;
import java.util.logging.Logger;

/**
 * Idiomatic Java wrapper for WebSocket client with dual streaming patterns.
 *
 * <p>Supports two modes of operation:
 * <ul>
 *   <li><b>Callback mode:</b> Provide a WebSocketListener for push-based events</li>
 *   <li><b>Pull mode:</b> Use poll()/take() to consume messages from a BlockingQueue</li>
 * </ul>
 *
 * <h2>Example - Callback Mode:</h2>
 * <pre>{@code
 * WebSocketListener listener = new WebSocketListener() {
 *     public void onConnected() {
 *         System.out.println("Connected!");
 *     }
 *     public void onAuthenticated(String dataJson) {
 *         System.out.println("Authenticated");
 *     }
 *     public void onUnauthenticated(String dataJson) {
 *         System.err.println("Rejected: " + dataJson);
 *     }
 *     public void onDisconnected(Boolean willReconnect) {
 *         System.out.println("Disconnected (will reconnect: " + willReconnect + ")");
 *     }
 *     public void onMessage(StreamMessage message) {
 *         System.out.println("Event: " + message.event());
 *     }
 *     public void onError(ErrorInfo error) {
 *         System.err.println("Error: " + error.message());
 *     }
 *     public void onReconnecting(Integer attempt) {
 *         System.out.println("Reconnecting, attempt " + attempt);
 *     }
 *     public void onReconnectFailed(Integer attempts) {
 *         System.err.println("Gave up after " + attempts + " attempts");
 *     }
 *     public void onMessagesDropped(Long count) {
 *         System.err.println("Dropped " + count + " messages");
 *     }
 * };
 *
 * try (FugleWebSocketClient client = FugleWebSocketClient.builder()
 *         .apiKey("YOUR_API_KEY")
 *         .stock()
 *         .listener(listener)
 *         .build()) {
 *
 *     client.connect().get();
 *     client.subscribe("trades", "2330").get();
 *     Thread.sleep(10000);
 * }
 * }</pre>
 *
 * <h2>Example - Pull Mode:</h2>
 * <pre>{@code
 * try (FugleWebSocketClient client = FugleWebSocketClient.builder()
 *         .apiKey("YOUR_API_KEY")
 *         .stock()
 *         .queueCapacity(1000)
 *         .build()) {
 *
 *     client.connect().get();
 *     client.subscribe("trades", "2330").get();
 *
 *     while (true) {
 *         StreamMessage msg = client.poll(1, TimeUnit.SECONDS);
 *         if (msg != null) {
 *             System.out.println("Event: " + msg.event());
 *         }
 *
 *         // Check for async errors
 *         if (client.hasErrors()) {
 *             String error = client.pollError();
 *             System.err.println("Async error: " + error);
 *         }
 *     }
 * }
 * }</pre>
 */
public class FugleWebSocketClient implements AutoCloseable {

    private final WebSocketClient webSocketClient;
    private final BlockingQueue<StreamMessage> messageQueue;
    private final BlockingQueue<String> errorQueue;
    /** The pull-mode listener, or null in callback mode. */
    private final InternalListener pullListener;
    /** The wrapped callback-mode listener, or null in pull mode. */
    private final SafeListener callbackListener;
    /**
     * Held while a connect starts and while {@link #close()} starts the
     * disconnect and releases the client, so no connect starts in between.
     */
    private final Object lifecycle = new Object();
    private volatile boolean closed;

    private FugleWebSocketClient(WebSocketClient webSocketClient,
                                  BlockingQueue<StreamMessage> messageQueue,
                                  BlockingQueue<String> errorQueue,
                                  InternalListener pullListener,
                                  SafeListener callbackListener) {
        this.webSocketClient = webSocketClient;
        this.messageQueue = messageQueue;
        this.errorQueue = errorQueue;
        this.pullListener = pullListener;
        this.callbackListener = callbackListener;
    }

    /**
     * Connect to the WebSocket server.
     *
     * @return CompletableFuture that completes when connected
     * @throws ApiException if connection fails
     * @throws AuthException if authentication fails
     */
    public CompletableFuture<Void> connect() {
        CompletableFuture<Void> connected;
        // Started, not waited for, under the lock.
        synchronized (lifecycle) {
            WebSocketClient open = open();
            if (pullListener != null) {
                pullListener.resume();
            }
            connected = open.connect();
        }
        return connected.exceptionally(e -> { throw FugleException.unwrap(e); });
    }

    /**
     * Replace the credential this client authenticates with from its next
     * connection attempt on: the next {@link #connect()} or automatic
     * reconnect. Any of the three kinds may replace any other. A connection
     * already authenticated is not authenticated again, so call it before a
     * token expires. Rejected credentials still end automatic reconnection;
     * set a new credential, then call {@link #connect()} again.
     *
     * <pre>{@code
     * ws.setCredentials(Credentials.sdkToken(newToken));
     * }</pre>
     *
     * @param credentials the credential, e.g. {@code Credentials.sdkToken(newToken)}
     * @throws NullPointerException if credentials is null
     * @throws FugleException code 1004 if the credential is blank; the
     *         current credential is then kept
     */
    public void setCredentials(Credentials credentials) {
        java.util.Objects.requireNonNull(credentials, "credentials");
        try {
            open().setCredentials(credentials.toRecord());
        } catch (Exception e) {
            throw FugleException.unwrap(e);
        }
    }

    /**
     * Disconnect from the WebSocket server.
     *
     * <p>The future completes once the listener has handled the connection's
     * remaining events, {@code onDisconnected} included. There is no timeout on
     * that wait: a listener method that blocks keeps it waiting for as long as
     * it does. Called from a listener method, it completes at once instead:
     * those events are delivered on the thread running that method, after it
     * returns.
     *
     * @return CompletableFuture that completes when disconnected
     */
    public CompletableFuture<Void> disconnect() {
        if (pullListener != null) {
            pullListener.stop();
        }
        CompletableFuture<Void> disconnected = open().disconnect();
        // From a listener method the SDK does not wait for the listener (#126),
        // but still for the connection to close, up to 5 seconds. Skip that too.
        if (callbackListener != null && callbackListener.isRunningOnCurrentThread()) {
            return CompletableFuture.completedFuture(null);
        }
        return disconnected;
    }

    /**
     * Check if currently connected.
     */
    public boolean isConnected() {
        try {
            return open().isConnected();
        } catch (Exception e) {
            throw FugleException.unwrap(e);
        }
    }

    /**
     * Check if the connection has ended: after {@link #disconnect()}, or after
     * the server closed it with no reconnect to follow. False while reconnecting.
     */
    public boolean isClosed() {
        try {
            return open().isClosed();
        } catch (Exception e) {
            throw FugleException.unwrap(e);
        }
    }

    /**
     * The endpoint this client connects to, e.g.
     * {@code wss://api.fugle.tw/marketdata/v1.0/stock/streaming}: the base URL
     * (host and path prefix), the version segment, then the product path.
     * Readable before {@link #connect()}.
     *
     * @throws FugleException code 1004 if the base URL is invalid, as
     *         {@code connect()} would report
     */
    public String url() {
        try {
            return open().url();
        } catch (Exception e) {
            throw FugleException.unwrap(e);
        }
    }

    /**
     * Messages dropped this connection because the message queue held
     * {@code messageBuffer} unread messages ({@link MessageOverflow#DROP_NEWEST}
     * drops the new message, {@link MessageOverflow#DROP_OLDEST} the oldest
     * unread one) or they waited longer than {@code messageMaxAge}.
     *
     * <p>Counted from the start of the current connection (every {@link #connect()}
     * or reconnect restarts it); after {@link #disconnect()} it still reads the
     * last connection's count. 0 before the first {@code connect()}.
     */
    public long messagesDroppedTotal() {
        try {
            return open().messagesDroppedTotal();
        } catch (Exception e) {
            throw FugleException.unwrap(e);
        }
    }

    /**
     * The last disconnect: who closed the connection ({@link DisconnectIntent})
     * and whether a reconnect follows. {@code null} before the first one.
     *
     * <p>Set before {@code onDisconnected} is called, so a listener reads the
     * disconnect it is handling. Never cleared: {@link #connect()}, a reconnect
     * and {@link #disconnect()} keep it, so it is a record of the last
     * disconnect, not the connection state. A reconnect given up
     * ({@code onReconnectFailed}) leaves it at the drop that started the
     * reconnect. After {@link #close()} it throws {@link FugleException}:
     * to read a disconnect you made, call {@link #disconnect()} and read it
     * before closing.
     */
    public DisconnectInfo lastDisconnect() {
        try {
            return open().lastDisconnect();
        } catch (Exception e) {
            throw FugleException.unwrap(e);
        }
    }

    /**
     * Send a ping message to the server. Fire-and-forget: the returned future
     * completes once the ping is queued to be sent, and the pong (if any)
     * arrives later via the message callback or pull queue. A ping still
     * queued when the connection closes may be lost. See
     * {@link #measureLatency()} for an awaitable round-trip measurement.
     *
     * @param state Optional state string echoed back in the pong response (nullable)
     * @return CompletableFuture that completes when the ping is queued
     */
    public CompletableFuture<Void> ping(String state) {
        return open().ping(state)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
    }

    /**
     * Send a ping and await the matching pong, returning the round-trip time
     * in milliseconds.
     *
     * @param timeoutMs Timeout in milliseconds (nullable; default: 5000)
     * @return CompletableFuture that completes with the round-trip time in milliseconds
     */
    public CompletableFuture<Double> measureLatency(Long timeoutMs) {
        return open().measureLatency(timeoutMs)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
    }

    /**
     * Send a ping and await the matching pong, using the default timeout (5000ms).
     *
     * @return CompletableFuture that completes with the round-trip time in milliseconds
     */
    public CompletableFuture<Double> measureLatency() {
        return measureLatency(null);
    }

    /**
     * Query the server for current subscriptions.
     * The response arrives via the message callback or pull queue.
     *
     * @return CompletableFuture that completes when the query is queued
     */
    public CompletableFuture<Void> querySubscriptions() {
        return open().querySubscriptions()
                .exceptionally(e -> { throw FugleException.unwrap(e); });
    }

    /**
     * Subscribe to a channel for a symbol.
     *
     * @param channel Channel name (e.g., "trades", "candles", "books")
     * @param symbol Symbol to subscribe (e.g., "2330")
     * @return CompletableFuture that completes when the request is queued,
     *     without waiting for the server's answer, a "subscribed" or "error" message
     * @throws ApiException if subscription fails
     */
    public CompletableFuture<Void> subscribe(String channel, String symbol) {
        return subscribeSession(channel, symbol, null);
    }

    /**
     * Subscribe to a channel for a symbol in the regular or after-hours (盤後) session.
     *
     * <p>FutOpt endpoint only: on the Stock endpoint this fails with error 1005
     * (even when {@code afterHours} is {@code false} — passing this overload at all
     * sets the after-hours option, and the Stock endpoint rejects the option itself).
     *
     * @param channel Channel name (e.g., "trades", "candles", "books")
     * @param symbol Contract symbol to subscribe
     * @param afterHours Whether to subscribe to the after-hours session
     * @return CompletableFuture that completes when the request is queued,
     *     without waiting for the server's answer, a "subscribed" or "error" message
     * @throws ApiException if subscription fails
     */
    public CompletableFuture<Void> subscribe(String channel, String symbol, boolean afterHours) {
        return subscribeSession(channel, symbol, afterHours);
    }

    private CompletableFuture<Void> subscribeSession(String channel, String symbol, Boolean afterHours) {
        SubscribeOptions opts = afterHours == null ? null : new SubscribeOptions(afterHours, null);
        return open().subscribe(channel, Collections.singletonList(symbol), opts)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
    }

    /**
     * Subscribe to a channel for one or more symbols.
     *
     * <p>All symbols are sent in a single frame; the server returns one
     * subscription id per symbol.
     *
     * @param channel Channel name (e.g., "trades", "candles", "books")
     * @param symbols Symbols to subscribe (e.g., {@code List.of("2330", "2317")})
     * @return CompletableFuture that completes when the request is queued,
     *     without waiting for the server's answer, a "subscribed" or "error" message
     * @throws ApiException if subscription fails
     */
    public CompletableFuture<Void> subscribe(String channel, List<String> symbols) {
        return subscribe(channel, symbols, null);
    }

    /**
     * Subscribe to a channel for one or more symbols, with session/lot options.
     *
     * <p>All symbols are sent in a single frame. {@code opts.intradayOddLot} is
     * Stock endpoint only; {@code opts.afterHours} is FutOpt endpoint only. Setting
     * the option for the wrong endpoint fails with error 1005.
     *
     * @param channel Channel name (e.g., "trades", "candles", "books")
     * @param symbols Symbols to subscribe (e.g., {@code List.of("2330", "2317")})
     * @param opts Subscribe options, or null for the defaults
     * @return CompletableFuture that completes when the request is queued,
     *     without waiting for the server's answer, a "subscribed" or "error" message
     * @throws ApiException if subscription fails
     */
    public CompletableFuture<Void> subscribe(String channel, List<String> symbols, SubscribeOptions opts) {
        return open().subscribe(channel, symbols, opts)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
    }

    /**
     * Unsubscribe from a channel for a symbol.
     *
     * @param channel Channel name
     * @param symbol Symbol to unsubscribe
     * @return CompletableFuture that completes when the request is queued,
     *     without waiting for the server's answer, an "unsubscribed" or "error" message
     */
    public CompletableFuture<Void> unsubscribe(String channel, String symbol) {
        return unsubscribeSession(channel, symbol, null);
    }

    /**
     * Unsubscribe a subscription made with {@link #subscribe(String, String, boolean)}.
     *
     * <p>Pass the same {@code afterHours}: an after-hours subscription is separate
     * from the regular one. FutOpt endpoint only: on the Stock endpoint this fails
     * with error 1005.
     *
     * @param channel Channel name
     * @param symbol Symbol to unsubscribe
     * @param afterHours The value passed to {@code subscribe}
     * @return CompletableFuture that completes when the request is queued,
     *     without waiting for the server's answer, an "unsubscribed" or "error" message
     */
    public CompletableFuture<Void> unsubscribe(String channel, String symbol, boolean afterHours) {
        return unsubscribeSession(channel, symbol, afterHours);
    }

    private CompletableFuture<Void> unsubscribeSession(String channel, String symbol, Boolean afterHours) {
        SubscribeOptions opts = afterHours == null ? null : new SubscribeOptions(afterHours, null);
        return open().unsubscribe(channel, Collections.singletonList(symbol), opts)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
    }

    /**
     * Unsubscribe from a channel for one or more symbols.
     *
     * @param channel Channel name
     * @param symbols Symbols to unsubscribe
     * @return CompletableFuture that completes when the request is queued,
     *     without waiting for the server's answer, an "unsubscribed" or "error" message
     */
    public CompletableFuture<Void> unsubscribe(String channel, List<String> symbols) {
        return unsubscribe(channel, symbols, null);
    }

    /**
     * Unsubscribe a subscription made with {@link #subscribe(String, List, SubscribeOptions)}.
     *
     * <p>Pass the same options: an after-hours or odd-lot subscription is separate
     * from the regular one.
     *
     * @param channel Channel name
     * @param symbols Symbols to unsubscribe
     * @param opts The options passed to {@code subscribe}
     * @return CompletableFuture that completes when the request is queued,
     *     without waiting for the server's answer, an "unsubscribed" or "error" message
     */
    public CompletableFuture<Void> unsubscribe(String channel, List<String> symbols, SubscribeOptions opts) {
        return open().unsubscribe(channel, symbols, opts)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
    }

    /**
     * Unsubscribe by the ids the server issued in its {@code subscribed} messages.
     *
     * <p>A reconnect does not restore these subscriptions. An empty list fails
     * with error 1005.
     *
     * @param ids Server subscription ids
     * @return CompletableFuture that completes when the unsubscribe is queued
     */
    public CompletableFuture<Void> unsubscribe(List<String> ids) {
        return open().unsubscribeIds(ids)
                .exceptionally(e -> { throw FugleException.unwrap(e); });
    }

    /**
     * Poll for the next message (non-blocking).
     *
     * <p>Only available in pull mode (when listener was not provided).
     *
     * @return Next message, or null if queue is empty
     */
    public StreamMessage poll() {
        if (messageQueue == null) {
            throw new IllegalStateException("poll() only available in pull mode (no listener provided)");
        }
        return messageQueue.poll();
    }

    /**
     * Poll for the next message with timeout.
     *
     * <p>Only available in pull mode (when listener was not provided).
     *
     * @param timeout Maximum time to wait
     * @param unit Time unit for timeout
     * @return Next message, or null if timeout expires
     * @throws InterruptedException if interrupted while waiting
     */
    public StreamMessage poll(long timeout, TimeUnit unit) throws InterruptedException {
        if (messageQueue == null) {
            throw new IllegalStateException("poll() only available in pull mode (no listener provided)");
        }
        return messageQueue.poll(timeout, unit);
    }

    /**
     * Take the next message (blocking).
     *
     * <p>Only available in pull mode (when listener was not provided). It keeps
     * waiting after {@link #disconnect()} or {@link #close()}: in a loop that has
     * to end, use {@link #poll(long, TimeUnit)}.
     *
     * @return Next message (blocks until available)
     * @throws InterruptedException if interrupted while waiting
     */
    public StreamMessage take() throws InterruptedException {
        if (messageQueue == null) {
            throw new IllegalStateException("take() only available in pull mode (no listener provided)");
        }
        return messageQueue.take();
    }

    /**
     * Get the current message queue size.
     *
     * <p>Only available in pull mode (when listener was not provided).
     *
     * @return Number of messages in queue
     */
    public int queueSize() {
        if (messageQueue == null) {
            throw new IllegalStateException("queueSize() only available in pull mode (no listener provided)");
        }
        return messageQueue.size();
    }

    /**
     * Check if any async errors have occurred.
     *
     * <p>Only available in pull mode (when listener was not provided).
     *
     * @return true if errors are in the error queue
     */
    public boolean hasErrors() {
        if (errorQueue == null) {
            throw new IllegalStateException("hasErrors() only available in pull mode (no listener provided)");
        }
        return !errorQueue.isEmpty();
    }

    /**
     * Poll for the next error (non-blocking).
     *
     * <p>Only available in pull mode (when listener was not provided).
     *
     * @return Next error message, or null if no errors
     */
    public String pollError() {
        if (errorQueue == null) {
            throw new IllegalStateException("pollError() only available in pull mode (no listener provided)");
        }
        return errorQueue.poll();
    }

    /**
     * The generated client, for every method. Its own check is not enough: it
     * lets calls through after {@link #close()} for as long as another thread
     * is inside one.
     */
    private WebSocketClient open() {
        if (closed) {
            throw new IllegalStateException("FugleWebSocketClient is closed");
        }
        return webSocketClient;
    }

    /**
     * Disconnect and release the client. A {@link #connect()} in progress and
     * an automatic reconnect are given up. It returns at once: the connection
     * closes in the background, within about 5 seconds if the server does not
     * answer. To know it is closed, call {@code disconnect().join()} first.
     *
     * <p>The listener still gets the connection's {@code onDisconnected},
     * possibly after this has returned. Do not use the client there: its
     * methods then throw. Calling this again does nothing. A client that is
     * only garbage collected keeps its connection.
     */
    @Override
    public void close() {
        synchronized (lifecycle) {
            if (closed) {
                return;
            }
            closed = true;
            if (pullListener != null) {
                pullListener.stop();
            }
            // Not waited for: it waits for the listener, which may be waiting
            // for this thread. The call keeps the native client until it ends.
            webSocketClient.disconnect();
            webSocketClient.close();
        }
    }

    /**
     * The reconnect record for core, or null to keep the core defaults. An
     * unset {@code enabled} stays null so core applies its default (on);
     * unset numbers are 0, meaning "use default".
     */
    static ReconnectConfigRecord toReconnectRecord(ReconnectOptions options) {
        if (options == null) {
            return null;
        }
        return new ReconnectConfigRecord(
            options.getEnabled(),
            options.getMaxAttempts() != null ? options.getMaxAttempts() : 0,
            options.getInitialDelayMs() != null ? options.getInitialDelayMs() : 0L,
            options.getMaxDelayMs() != null ? options.getMaxDelayMs() : 0L
        );
    }

    /**
     * The health check record for core, or null to keep the core defaults.
     * An unset {@code enabled} stays null so core applies its default (on);
     * the heartbeat timeout, idle probe and probe timeout take 0 for "use
     * default", and probeEnabled defaults to false.
     */
    static HealthCheckConfigRecord toHealthCheckRecord(HealthCheckOptions options) {
        if (options == null) {
            return null;
        }
        return new HealthCheckConfigRecord(
            options.getEnabled(),
            options.getHeartbeatTimeoutMs() != null ? options.getHeartbeatTimeoutMs() : 0L,
            options.getProbeEnabled() != null ? options.getProbeEnabled() : false,
            options.getIdleProbeAfterMs() != null ? options.getIdleProbeAfterMs() : 0L,
            options.getProbeTimeoutMs() != null ? options.getProbeTimeoutMs() : 0L
        );
    }

    /**
     * Create a new builder.
     */
    public static Builder builder() {
        return new Builder();
    }

    /**
     * Builder for FugleWebSocketClient.
     */
    public static class Builder {
        private String apiKey;
        private String bearerToken;
        private String sdkToken;
        private String baseUrl;
        private WebSocketEndpoint endpoint = WebSocketEndpoint.STOCK;
        private SafeListener listener;
        private int queueCapacity = 10000;
        private ReconnectOptions reconnectOptions;
        private HealthCheckOptions healthCheckOptions;
        private MessageOverflow messageOverflow;
        private Integer messageBuffer;
        private Long messageMaxAgeMs;

        private Builder() {}

        /**
         * Set API key for authentication.
         */
        public Builder apiKey(String apiKey) {
            this.apiKey = apiKey;
            return this;
        }

        /**
         * Set bearer token for OAuth authentication.
         */
        public Builder bearerToken(String bearerToken) {
            this.bearerToken = bearerToken;
            return this;
        }

        /**
         * Set SDK token for legacy authentication.
         */
        public Builder sdkToken(String sdkToken) {
            this.sdkToken = sdkToken;
            return this;
        }

        /**
         * Set custom base URL for WebSocket endpoint.
         *
         * @param baseUrl Custom base URL (e.g., "wss://custom.example.com")
         * @return This builder for chaining
         */
        public Builder baseUrl(String baseUrl) {
            this.baseUrl = baseUrl;
            return this;
        }

        /**
         * Use stock market data endpoint (default).
         */
        public Builder stock() {
            this.endpoint = WebSocketEndpoint.STOCK;
            return this;
        }

        /**
         * Use futures and options market data endpoint.
         */
        public Builder futopt() {
            this.endpoint = WebSocketEndpoint.FUT_OPT;
            return this;
        }

        /**
         * Use futures and options market data endpoint (alias).
         */
        public Builder futOpt() {
            return futopt();
        }

        /**
         * Provide a listener for callback mode (push-based events).
         *
         * <p>If a listener is provided, poll()/take() methods will throw IllegalStateException.
         *
         * <p>The listener is wrapped in {@link SafeListener} (#83): an
         * exception thrown by any of its methods (other than {@code onError})
         * is caught, reported to its own {@code onError} as a code 3004
         * {@code CALLBACK_FAILED} error, and the stream keeps running.
         */
        public Builder listener(WebSocketListener listener) {
            this.listener = listener == null ? null : new SafeListener(listener);
            return this;
        }

        /**
         * Set message queue capacity for pull mode.
         *
         * <p>Default: 10000
         * <p>Only used when no listener is provided.
         * <p>In pull mode a message waits in this queue after the SDK's own
         * message queue, and {@link MessageOverflow#DROP_OLDEST} and
         * {@link #messageMaxAge} do not cover it: keep it small when relying
         * on either.
         */
        public Builder queueCapacity(int capacity) {
            this.queueCapacity = capacity;
            return this;
        }

        /**
         * Set reconnection options for WebSocket client.
         *
         * @param reconnectOptions Reconnection configuration
         * @return This builder for chaining
         */
        public Builder reconnect(ReconnectOptions reconnectOptions) {
            this.reconnectOptions = reconnectOptions;
            return this;
        }

        /**
         * Set health check options for WebSocket client.
         *
         * @param healthCheckOptions Health check configuration
         * @return This builder for chaining
         */
        public Builder healthCheck(HealthCheckOptions healthCheckOptions) {
            this.healthCheckOptions = healthCheckOptions;
            return this;
        }

        /**
         * Set what happens to an inbound message while the message queue
         * already holds {@code messageBuffer} unread messages.
         *
         * <p>Default: {@link MessageOverflow#DROP_NEWEST}.
         *
         * @param messageOverflow Overflow behavior
         * @return This builder for chaining
         */
        public Builder messageOverflow(MessageOverflow messageOverflow) {
            this.messageOverflow = messageOverflow;
            return this;
        }

        /**
         * Set how many unread messages the message queue holds before
         * {@code messageOverflow} applies.
         *
         * <p>Default: 4096.
         *
         * @param messageBuffer Must be greater than 0
         * @return This builder for chaining
         * @throws IllegalArgumentException if messageBuffer is not greater than 0
         */
        public Builder messageBuffer(int messageBuffer) {
            if (messageBuffer <= 0) {
                throw new IllegalArgumentException("messageBuffer must be > 0");
            }
            this.messageBuffer = messageBuffer;
            return this;
        }

        /**
         * Set how long an unread message may wait in the SDK's message queue.
         * When the next message arrives, unread messages older than this are
         * dropped and counted like any other drop. Works with every
         * {@link MessageOverflow} policy.
         *
         * <p>Default: no limit.
         *
         * <p>It does not cover the pull queue: in pull mode a message also
         * waits in the {@code queueCapacity} queue, so keep that small when
         * relying on a max age.
         *
         * @param maxAge At least 1 millisecond (core takes milliseconds); a
         *     duration beyond {@code Long.MAX_VALUE} milliseconds is clamped
         *     to {@code Long.MAX_VALUE} (effectively no limit)
         * @return This builder for chaining
         * @throws IllegalArgumentException if maxAge is null or shorter than 1 ms
         */
        public Builder messageMaxAge(java.time.Duration maxAge) {
            if (maxAge == null || maxAge.compareTo(java.time.Duration.ofMillis(1)) < 0) {
                throw new IllegalArgumentException("messageMaxAge must be at least 1 ms");
            }
            long ms;
            try {
                ms = maxAge.toMillis();
            } catch (ArithmeticException overflow) {
                ms = Long.MAX_VALUE;
            }
            this.messageMaxAgeMs = ms;
            return this;
        }

        /**
         * Build the FugleWebSocketClient.
         *
         * @throws FugleException with code 1004 if not exactly one non-empty
         *     authentication method is provided (empty or whitespace-only values
         *     count as not provided)
         */
        public FugleWebSocketClient build() {
            WebSocketListener effectiveListener;
            BlockingQueue<StreamMessage> messageQueue;
            BlockingQueue<String> errorQueue;
            InternalListener pullListener;

            if (listener != null) {
                // Callback mode: use provided listener directly
                effectiveListener = listener;
                messageQueue = null;
                errorQueue = null;
                pullListener = null;
            } else {
                // Pull mode: create internal listener with BlockingQueue
                messageQueue = new LinkedBlockingQueue<>(queueCapacity);
                errorQueue = new LinkedBlockingQueue<>();

                pullListener = new InternalListener(messageQueue, errorQueue);
                effectiveListener = pullListener;
            }

            // Convert config options to UniFFI record types
            ReconnectConfigRecord reconnectRecord = toReconnectRecord(reconnectOptions);
            HealthCheckConfigRecord healthCheckRecord = toHealthCheckRecord(healthCheckOptions);

            // Unset overflow/buffer/max age all mean "use the core defaults"
            // (DropNewest, 4096), so leave the whole record null then.
            MessageQueueConfigRecord messageQueueRecord = null;
            if (messageOverflow != null || messageBuffer != null || messageMaxAgeMs != null) {
                MessageOverflowRecord overflowRecord = messageOverflow != null
                    ? MessageOverflowRecord.valueOf(messageOverflow.name())
                    : MessageOverflowRecord.DROP_NEWEST;
                messageQueueRecord = new MessageQueueConfigRecord(
                    overflowRecord,
                    messageBuffer != null ? messageBuffer : 0,
                    messageMaxAgeMs != null ? messageMaxAgeMs : 0L
                );
            }

            // Core requires exactly one non-blank credential (ConfigError,
            // code 1004) and sends it in the auth frame as apikey, token or
            // sdkToken to match its kind.
            WebSocketClient client;
            try {
                client = WebSocketClient.newWithCredentials(
                    new CredentialsRecord(apiKey, bearerToken, sdkToken), effectiveListener, endpoint, baseUrl,
                    reconnectRecord, healthCheckRecord, null, null, messageQueueRecord,
                    // Connection settings (auth timeout, #199): the core
                    // default until the Java builder exposes them.
                    null
                );
            } catch (MarketDataException e) {
                throw FugleException.from(e);
            }

            return new FugleWebSocketClient(client, messageQueue, errorQueue, pullListener, listener);
        }
    }

    /**
     * Wraps a user-provided {@link WebSocketListener} (callback mode only)
     * so an exception it throws cannot cross the FFI boundary (#83): it is
     * caught, reported to the listener's own {@code onError} as a code 3004
     * {@code CALLBACK_FAILED} error (throttled — see {@link ReportThrottle}),
     * and the stream keeps running. An exception from {@code onError}
     * itself — whether reporting a callback failure or a normal SDK error —
     * is neither re-thrown nor re-reported; it is logged at {@code WARNING}.
     *
     * <p>Pull mode's {@link InternalListener} is not wrapped: it is internal
     * to this class and does not call into user code.
     */
    static final class SafeListener implements WebSocketListener {
        /** Numeric code for a listener callback throwing (mirrors the Rust core's error_code table). */
        static final int CALLBACK_FAILED_CODE = 3004;

        private static final Logger LOGGER = Logger.getLogger(FugleWebSocketClient.class.getName());

        private final WebSocketListener delegate;
        private final ReportThrottle throttle;
        /** True on the thread while it runs one of this listener's methods. */
        private final ThreadLocal<Boolean> running = ThreadLocal.withInitial(() -> false);

        SafeListener(WebSocketListener delegate) {
            this(delegate, new ReportThrottle());
        }

        /** Test-only constructor to inject the throttle's clock. */
        SafeListener(WebSocketListener delegate, ReportThrottle throttle) {
            this.delegate = delegate;
            this.throttle = throttle;
        }

        @Override
        public void onConnected() {
            invoke("onConnected", delegate::onConnected);
        }

        @Override
        public void onAuthenticated(String dataJson) {
            invoke("onAuthenticated", () -> delegate.onAuthenticated(dataJson));
        }

        @Override
        public void onUnauthenticated(String dataJson) {
            invoke("onUnauthenticated", () -> delegate.onUnauthenticated(dataJson));
        }

        @Override
        public void onDisconnected(Boolean willReconnect) {
            invoke("onDisconnected", () -> delegate.onDisconnected(willReconnect));
        }

        @Override
        public void onMessage(StreamMessage message) {
            invoke("onMessage", () -> delegate.onMessage(message));
        }

        @Override
        public void onError(ErrorInfo error) {
            invokeOnError(() -> delegate.onError(error));
        }

        @Override
        public void onReconnecting(Integer attempt) {
            invoke("onReconnecting", () -> delegate.onReconnecting(attempt));
        }

        @Override
        public void onReconnectFailed(Integer attempts) {
            invoke("onReconnectFailed", () -> delegate.onReconnectFailed(attempts));
        }

        @Override
        public void onMessagesDropped(Long count) {
            invoke("onMessagesDropped", () -> delegate.onMessagesDropped(count));
        }

        /** Whether the current thread is running one of this listener's methods. */
        boolean isRunningOnCurrentThread() {
            return running.get();
        }

        /** Run a listener method; a thrown exception is reported via onError instead of crossing the FFI boundary. */
        private void invoke(String methodName, Runnable call) {
            running.set(true);
            try {
                call.run();
            } catch (Exception ex) {
                reportCallbackFailure(methodName, ex);
            } finally {
                running.remove();
            }
        }

        /** Run onError itself; a thrown exception is logged, never re-thrown or re-reported. */
        private void invokeOnError(Runnable call) {
            running.set(true);
            try {
                call.run();
            } catch (Exception ex) {
                LOGGER.log(Level.WARNING, "WebSocketListener.onError threw", ex);
            } finally {
                running.remove();
            }
        }

        private void reportCallbackFailure(String methodName, Exception ex) {
            Long count = throttle.record();
            if (count == null) {
                return;
            }

            String message = "Listener " + methodName + " threw " + ex.getClass().getName()
                    + ": " + ex.getMessage() + " (" + count + " in the last 1s)";
            ErrorInfo error = new ErrorInfo(
                    CALLBACK_FAILED_CODE,
                    ErrorSourceKind.CLIENT,
                    message,
                    null,
                    null,
                    null,
                    Collections.emptyMap()
            );

            invokeOnError(() -> delegate.onError(error));
        }
    }

    /**
     * Internal listener for pull mode that forwards events to BlockingQueues.
     *
     * <p>A full message queue holds the SDK's delivery until {@code poll()}
     * makes room, so messages you do not keep up with are dropped (per
     * {@code messageOverflow}), counted in {@code messagesDroppedTotal()} and
     * reported on the error queue by the SDK itself, never silently here.
     * {@code disconnect()} and {@code close()} end the wait.
     */
    static class InternalListener implements WebSocketListener {
        /** How often a wait for queue room re-checks for disconnect/close. */
        private static final long WAIT_SLICE_MS = 100;

        private final BlockingQueue<StreamMessage> messageQueue;
        private final BlockingQueue<String> errorQueue;
        /**
         * The current connection's stop flag. A new one per connection, so a
         * wait from before {@code disconnect()} still ends when
         * {@code connect()} is called right after it.
         */
        private final AtomicReference<AtomicBoolean> stopped =
                new AtomicReference<>(new AtomicBoolean(false));

        InternalListener(BlockingQueue<StreamMessage> messageQueue,
                        BlockingQueue<String> errorQueue) {
            this.messageQueue = messageQueue;
            this.errorQueue = errorQueue;
        }

        /** Stop waiting for queue room: the connection is being closed. */
        void stop() {
            stopped.get().set(true);
        }

        /**
         * A new connection: wait for queue room again. Keeps the flag while it
         * is not stopped, so a {@code connect()} refused because a connection
         * is live leaves that connection's waits ending on {@code disconnect()}.
         */
        void resume() {
            stopped.updateAndGet(flag -> flag.get() ? new AtomicBoolean(false) : flag);
        }

        @Override
        public void onConnected() {
            // No action needed in pull mode
        }

        @Override
        public void onAuthenticated(String dataJson) {
            // No action needed in pull mode
        }

        @Override
        public void onUnauthenticated(String dataJson) {
            // Credential rejection surfaces on the error queue, as it did
            // when it was reported through onError.
            errorQueue.offer("Unauthenticated: " + (dataJson == null ? "" : dataJson));
        }

        @Override
        public void onDisconnected(Boolean willReconnect) {
            // No action needed in pull mode
        }

        @Override
        public void onMessage(StreamMessage message) {
            // Wait for room: holding the SDK here leaves the backlog to its
            // own queue, which drops and reports per messageOverflow.
            AtomicBoolean connectionStopped = stopped.get();
            try {
                while (!connectionStopped.get()) {
                    if (messageQueue.offer(message, WAIT_SLICE_MS, TimeUnit.MILLISECONDS)) {
                        return;
                    }
                }
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
        }

        @Override
        public void onError(ErrorInfo error) {
            // Offer the human-readable message to the error queue, same as
            // before this callback carried a structured ErrorInfo. Callers
            // that need `code` / `sourceKind` / HTTP details should switch
            // to callback mode and read them off the ErrorInfo directly.
            errorQueue.offer(error.message());
        }

        @Override
        public void onReconnecting(Integer attempt) {
            // No action needed in pull mode
        }

        @Override
        public void onReconnectFailed(Integer attempts) {
            errorQueue.offer("All " + attempts + " reconnection attempts exhausted");
        }

        @Override
        public void onMessagesDropped(Long count) {
            // Reported through the error queue, like onUnauthenticated and
            // onReconnectFailed; there is no dedicated queue for this event.
            errorQueue.offer("Dropped " + count + " message(s): listener fell behind");
        }
    }
}
