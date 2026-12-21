package tw.com.fugle.marketdata;

/**
 * What the client does with an inbound message while the message queue
 * already holds {@code messageBuffer} unread messages.
 *
 * <p>Used with {@link FugleWebSocketClient.Builder#messageOverflow} and
 * {@link FugleWebSocketClient.Builder#messageBuffer}.
 */
public enum MessageOverflow {
    /**
     * Drop new messages and report them through the listener's
     * {@code onMessagesDropped(count)} callback (default).
     */
    DROP_NEWEST,

    /**
     * Never drop: the queue grows while the listener falls behind.
     */
    UNBOUNDED,

    /**
     * Drop the oldest unread message to make room for a new one, so the
     * listener always catches up to the latest messages. The
     * {@code onMessagesDropped(count)} report takes the place of the
     * discarded message in the queue.
     *
     * <p>In pull mode a message also waits in the {@code queueCapacity} queue,
     * which this policy does not cover: keep {@code queueCapacity} small when
     * relying on it.
     */
    DROP_OLDEST;
}
