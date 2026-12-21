// channel_wrapper.go - Idiomatic Go channel wrapper for WebSocket streaming
//
// This wrapper provides a channel-based API for consuming WebSocket messages,
// which is more idiomatic in Go than callback-based patterns.
//
// Usage:
//
//	client, err := marketdata_uniffi.NewStreamingClient(apiKey, 100)
//	if err != nil {
//	    log.Fatal(err)
//	}
//	defer client.Close()
//
//	if err := client.Connect(); err != nil {
//	    log.Fatal(err)
//	}
//
//	if err := client.Subscribe("trades", "2330"); err != nil {
//	    log.Fatal(err)
//	}
//
//	for {
//	    select {
//	    case msg, ok := <-client.Messages():
//	        if !ok {
//	            return
//	        }
//	        fmt.Printf("Got: %s %s\n", msg.Event, *msg.Symbol)
//	    case err := <-client.Errors():
//	        log.Println(err)
//	    }
//	}
//
// Errors() holds 10 errors. When it is full the oldest is dropped to make room
// for a new one, so leaving it unread never holds up Messages(); read it to
// see errors as they happen. Messages-dropped reports are weaker still: they
// are skipped when Errors() is full and never displace an error (see
// OnMessagesDropped).
//
// Callback mode (NewFugleWebSocketClient with WithListener) skips the channels:
// Messages() and Errors() are returned already closed and the listener hears
// every event.
package marketdata_uniffi

import (
	"fmt"
	"sync"
)

// MessageChannel provides Go channel-based access to WebSocket messages
type MessageChannel struct {
	messages chan StreamMessage
	errors   chan error
	done     chan struct{}
	once     sync.Once
	// mu keeps Close from closing messages/errors while a callback is
	// sending on them: senders hold the read lock, Close takes the write
	// lock after closing done, which releases any sender blocked on a full
	// buffer.
	mu sync.RWMutex
}

// NewMessageChannel creates a channel-based message receiver
func NewMessageChannel(bufferSize int) *MessageChannel {
	if bufferSize <= 0 {
		bufferSize = 100
	}
	return &MessageChannel{
		messages: make(chan StreamMessage, bufferSize),
		errors:   make(chan error, 10),
		done:     make(chan struct{}),
	}
}

// Messages returns the channel for receiving messages
func (mc *MessageChannel) Messages() <-chan StreamMessage {
	return mc.messages
}

// Errors returns the channel for receiving errors
func (mc *MessageChannel) Errors() <-chan error {
	return mc.errors
}

// isClosed reports whether Close has been called
func (mc *MessageChannel) isClosed() bool {
	select {
	case <-mc.done:
		return true
	default:
		return false
	}
}

// Close closes all channels
func (mc *MessageChannel) Close() {
	mc.once.Do(func() {
		close(mc.done)
		mc.mu.Lock()
		defer mc.mu.Unlock()
		close(mc.messages)
		close(mc.errors)
	})
}

// sendMessage delivers message unless the channel has been closed.
func (mc *MessageChannel) sendMessage(message StreamMessage) {
	mc.mu.RLock()
	defer mc.mu.RUnlock()
	select {
	case <-mc.done:
		return
	default:
	}
	select {
	case mc.messages <- message:
	case <-mc.done:
		// Channel closed, drop message
	}
}

// trySendError delivers err if Errors() has room, and otherwise skips it.
func (mc *MessageChannel) trySendError(err error) {
	mc.mu.RLock()
	defer mc.mu.RUnlock()
	select {
	case <-mc.done:
		return
	default:
	}
	select {
	case mc.errors <- err:
	default:
		// Errors() is full: skip rather than hold up Messages()
	}
}

// sendError delivers err unless the channel has been closed. It never blocks:
// when Errors() is full the oldest error is dropped to make room.
//
// The read lock is held throughout and Close takes the write lock before
// closing errors, so the loop never meets a closed channel. Every step is
// non-blocking, so it ends even with several senders competing for room.
func (mc *MessageChannel) sendError(err error) {
	mc.mu.RLock()
	defer mc.mu.RUnlock()
	select {
	case <-mc.done:
		return
	default:
	}
	for {
		select {
		case mc.errors <- err:
			return
		default:
		}
		select {
		case <-mc.errors:
		default:
		}
	}
}

// channelListener implements WebSocketListener, forwarding to channels
type channelListener struct {
	ch *MessageChannel
}

// Ensure channelListener implements WebSocketListener
var _ WebSocketListener = (*channelListener)(nil)

// OnConnected implements WebSocketListener
func (l *channelListener) OnConnected() {
	// Transport established - authentication follows
}

// OnAuthenticated implements WebSocketListener
func (l *channelListener) OnAuthenticated(dataJson *string) {
	// Connection usable - could send event on separate channel if needed
}

// OnUnauthenticated implements WebSocketListener
func (l *channelListener) OnUnauthenticated(dataJson *string) {
	data := ""
	if dataJson != nil {
		data = *dataJson
	}
	l.ch.sendError(fmt.Errorf("unauthenticated: %s", data))
}

// OnDisconnected implements WebSocketListener
//
// The channels stay open while the client reconnects, so a range over
// Messages() keeps receiving once the connection is restored.
func (l *channelListener) OnDisconnected(willReconnect bool) {
	if !willReconnect {
		l.ch.Close()
	}
}

// OnMessage implements WebSocketListener
func (l *channelListener) OnMessage(message StreamMessage) {
	l.ch.sendMessage(message)
}

// OnError implements WebSocketListener
//
// Delivers a *StreamError carrying the unified ErrorInfo, instead of a
// formatted string, so callers reading Errors() can branch on
// ErrorInfoOf(err) (code, source kind, HTTP status) without parsing text.
func (l *channelListener) OnError(info ErrorInfo) {
	l.ch.sendError(&StreamError{Info: info})
}

// OnReconnecting implements WebSocketListener
func (l *channelListener) OnReconnecting(attempt uint32) {
	// Could send reconnecting event on error channel
}

// OnReconnectFailed implements WebSocketListener
//
// Terminal: no Disconnected follows, so the channels are closed here.
func (l *channelListener) OnReconnectFailed(attempts uint32) {
	l.ch.sendError(fmt.Errorf("all %d reconnection attempts exhausted", attempts))
	l.ch.Close()
}

// OnMessagesDropped implements WebSocketListener
//
// Reported when messages were dropped because Messages() fell behind while
// the queue held its configured buffer of unread messages
// (MessageOverflowDropNewest, or MessageOverflowDropOldest, which drops the
// oldest unread message instead) or WithMessageMaxAge elapsed. Not terminal,
// so like OnError and OnUnauthenticated it is forwarded on Errors() without
// closing the channels; count is the number dropped since the previous report.
//
// Unlike other errors it never waits for room on Errors(): a caller that
// reads only Messages() keeps receiving, and the report is skipped.
// MessagesDroppedTotal() still counts every drop.
func (l *channelListener) OnMessagesDropped(count uint64) {
	l.ch.trySendError(fmt.Errorf("messages dropped: %d", count))
}

// StreamingClient wraps WebSocketClient with channel-based API
//
// This provides an idiomatic Go interface for consuming WebSocket messages
// using channels and range loops instead of callbacks.
type StreamingClient struct {
	client  *WebSocketClient
	channel *MessageChannel
	// listenerMode is true when the caller's WebSocketListener receives the
	// events (WithListener); channel is then closed from the start.
	listenerMode bool

	// mu guards closing, closed and lastDisconnect: Close() destroys client,
	// so LastDisconnect() after it reads the record Close() kept. It is not
	// held while disconnecting, which waits for the listener. closing is set
	// by the first Close(); later or concurrent calls return at once instead
	// of waiting for it, so Close() called from a listener (which the first
	// Close() is waiting for) cannot deadlock.
	mu             sync.RWMutex
	closing        bool
	closed         bool
	lastDisconnect *DisconnectInfo
}

// NewStreamingClient creates a channel-based streaming client for stock market data
//
// The bufferSize parameter controls how many messages can be buffered in the channel.
// Use a larger buffer if message processing may be slower than message arrival.
func NewStreamingClient(apiKey string, bufferSize int) (*StreamingClient, error) {
	ch := NewMessageChannel(bufferSize)
	listener := &channelListener{ch: ch}

	// Create WebSocket client with our channel listener
	client := NewWebSocketClient(apiKey, listener)

	return &StreamingClient{
		client:  client,
		channel: ch,
	}, nil
}

// NewStreamingClientWithEndpoint creates a channel-based streaming client for a specific endpoint
//
// Use WebSocketEndpointStock for stock market data or WebSocketEndpointFutOpt for futures/options.
func NewStreamingClientWithEndpoint(apiKey string, endpoint WebSocketEndpoint, bufferSize int) (*StreamingClient, error) {
	ch := NewMessageChannel(bufferSize)
	listener := &channelListener{ch: ch}

	// Create WebSocket client with endpoint specification
	client := WebSocketClientNewWithEndpoint(apiKey, listener, endpoint)

	return &StreamingClient{
		client:  client,
		channel: ch,
	}, nil
}

// Connect establishes WebSocket connection
//
// Channel mode: once Messages() is closed — after Disconnect(), or after the
// server closed the connection with no reconnect to follow — it fails with
// ClientClosed (code 2010) instead of connecting with nowhere to deliver
// messages: create a new client to stream again.
//
// Callback mode (WithListener): Disconnect() keeps the client, so Connect()
// works again after it. Only Close() ends it.
//
// In both modes, once Close() has been called (or is in progress) Connect()
// fails with ClientClosed (code 2010).
//
// Do not call Connect() and Close() at the same time from different
// goroutines: Close() may release the client while Connect() is using it.
func (sc *StreamingClient) Connect() error {
	sc.mu.RLock()
	closed := sc.closed || sc.closing
	sc.mu.RUnlock()
	if closed {
		return NewMarketDataErrorClientClosed(ErrorInfo{
			Code:       2010,
			SourceKind: ErrorSourceKindClient,
			Message:    "Client closed: create a new client to connect again",
		})
	}
	if !sc.listenerMode && sc.channel.isClosed() {
		return NewMarketDataErrorClientClosed(ErrorInfo{
			Code:       2010,
			SourceKind: ErrorSourceKindClient,
			Message:    "Messages() is closed: create a new client to connect again",
		})
	}
	err := sc.client.Connect()
	if err != nil {
		return fmt.Errorf("connect failed: %w", err)
	}
	return nil
}

// Subscribe adds a subscription to a channel/symbol pair
//
// Valid channels: "trades", "candles", "books", "aggregates", "indices" on the
// Stock endpoint; "trades", "candles", "books", "aggregates" on FutOpt.
// WithAfterHours is FutOpt only; WithIntradayOddLot is Stock only; using
// either on the other endpoint is error 1005. Single symbol sends a
// "symbol" frame field; see SubscribeMany for multiple symbols in one frame.
func (sc *StreamingClient) Subscribe(channel, symbol string, opts ...SubscribeOption) error {
	err := sc.client.Subscribe(channel, []string{symbol}, subscribeOptions(opts))
	if err != nil {
		return fmt.Errorf("subscribe failed: %w", err)
	}
	return nil
}

// SubscribeMany adds a subscription to a channel for multiple symbols in a
// single frame.
//
// Valid channels: "trades", "candles", "books", "aggregates", "indices" on the
// Stock endpoint; "trades", "candles", "books", "aggregates" on FutOpt.
// WithAfterHours is FutOpt only; WithIntradayOddLot is Stock only; using
// either on the other endpoint is error 1005.
func (sc *StreamingClient) SubscribeMany(channel string, symbols []string, opts ...SubscribeOption) error {
	err := sc.client.Subscribe(channel, symbols, subscribeOptions(opts))
	if err != nil {
		return fmt.Errorf("subscribe failed: %w", err)
	}
	return nil
}

// Unsubscribe removes a subscription
//
// Pass the same options as the Subscribe call: an after-hours or
// intraday-odd-lot subscription is separate from the regular one.
func (sc *StreamingClient) Unsubscribe(channel, symbol string, opts ...SubscribeOption) error {
	err := sc.client.Unsubscribe(channel, []string{symbol}, subscribeOptions(opts))
	if err != nil {
		return fmt.Errorf("unsubscribe failed: %w", err)
	}
	return nil
}

// UnsubscribeMany removes a subscription for multiple symbols in a single
// frame.
//
// Pass the same options as the SubscribeMany call: an after-hours or
// intraday-odd-lot subscription is separate from the regular one.
func (sc *StreamingClient) UnsubscribeMany(channel string, symbols []string, opts ...SubscribeOption) error {
	err := sc.client.Unsubscribe(channel, symbols, subscribeOptions(opts))
	if err != nil {
		return fmt.Errorf("unsubscribe failed: %w", err)
	}
	return nil
}

// UnsubscribeIds removes the subscriptions named by the ids the server issued
// in its "subscribed" messages
//
// A reconnect does not restore them. Passing no ids is error 1005.
func (sc *StreamingClient) UnsubscribeIds(ids ...string) error {
	if ids == nil {
		ids = []string{}
	}
	err := sc.client.UnsubscribeIds(ids)
	if err != nil {
		return fmt.Errorf("unsubscribe failed: %w", err)
	}
	return nil
}

// Messages returns the message channel for range iteration
//
// Channel mode: closed when the WebSocket connection is closed. Its capacity
// is 100, or WithChannelBuffer (NewStreamingClient: its bufferSize).
//
// Callback mode (WithListener): already closed, and nothing is ever sent;
// messages go to the listener.
func (sc *StreamingClient) Messages() <-chan StreamMessage {
	return sc.channel.Messages()
}

// Errors returns the error channel
//
// Monitor this channel to handle WebSocket errors. It holds 10 (not affected by
// WithChannelBuffer); when full, the oldest error is dropped for a new one, so
// an unread Errors() never blocks Messages().
//
// Callback mode (WithListener): already closed; errors go to the listener's
// OnError.
func (sc *StreamingClient) Errors() <-chan error {
	return sc.channel.Errors()
}

// IsConnected returns true if the WebSocket is connected
func (sc *StreamingClient) IsConnected() bool {
	return sc.client.IsConnected()
}

// IsClosed returns true once the server has closed the connection with no
// reconnect to follow. False while reconnecting.
func (sc *StreamingClient) IsClosed() bool {
	return sc.client.IsClosed()
}

// URL returns the endpoint this client connects to, e.g.
// wss://api.fugle.tw/marketdata/v1.0/stock/streaming: the base URL (host and
// path prefix), the version segment, then the product path. Readable before
// Connect().
//
// It returns the config error (code 1004) Connect() would when the base URL
// is invalid.
func (sc *StreamingClient) URL() (string, error) {
	return sc.client.Url()
}

// MessagesDroppedTotal returns the number of messages dropped because the
// reader fell behind — Messages() in channel mode, the listener's OnMessage in
// callback mode — while the queue held its configured buffer of unread
// messages (MessageOverflowDropNewest or MessageOverflowDropOldest) or they
// waited longer than WithMessageMaxAge.
//
// Counted from the start of the current connection (every Connect() or
// reconnect restarts it); after disconnecting it still reads the last
// connection's count. 0 before the first Connect().
func (sc *StreamingClient) MessagesDroppedTotal() uint64 {
	return sc.client.MessagesDroppedTotal()
}

// LastDisconnect returns the last disconnect: who closed the connection
// (DisconnectIntentClient, DisconnectIntentServer, DisconnectIntentNetwork)
// and whether a reconnect follows. nil before the first one.
//
// Set before the listener hears of the disconnect, and never cleared:
// Connect(), a reconnect and disconnecting keep it, so it is a record of the
// last disconnect, not the connection state. A reconnect given up leaves it
// at the drop that started the reconnect. Once Messages() is closed (channel
// mode), or after OnDisconnected(false) or OnReconnectFailed (callback mode),
// this is where to find why. After Close() it returns the record Close() kept
// (intent DisconnectIntentClient if it was connected), or nil if there was
// none.
//
// Called from a listener handler, Close() does not make LastDisconnect()
// reflect that disconnect: Close() stores the record before the Disconnected
// event is handled. A caller that returned early from Close() because another
// Close() was in progress must wait for that first Close() to finish before
// it can rely on reading the record Close() kept; until then other methods
// may succeed or panic.
func (sc *StreamingClient) LastDisconnect() *DisconnectInfo {
	sc.mu.RLock()
	defer sc.mu.RUnlock()
	if sc.closed {
		return sc.lastDisconnect
	}
	return sc.client.LastDisconnect()
}

// Ping sends a ping message to the server. Fire-and-forget: it returns once
// the ping is sent, and the pong (if any) arrives later via Messages(). The
// optional state string will be echoed back in the pong response. See
// MeasureLatency for an awaitable round-trip measurement.
func (sc *StreamingClient) Ping(state *string) error {
	err := sc.client.Ping(state)
	if err != nil {
		return fmt.Errorf("ping failed: %w", err)
	}
	return nil
}

// MeasureLatency sends a ping and waits for the matching pong, returning the
// round-trip time in milliseconds. timeoutMs is optional (default: 5000).
func (sc *StreamingClient) MeasureLatency(timeoutMs *uint64) (float64, error) {
	latency, err := sc.client.MeasureLatency(timeoutMs)
	if err != nil {
		return 0, fmt.Errorf("measure latency failed: %w", err)
	}
	return latency, nil
}

// QuerySubscriptions sends a query to the server for current subscriptions.
// The response arrives via the Messages() channel.
func (sc *StreamingClient) QuerySubscriptions() error {
	err := sc.client.QuerySubscriptions()
	if err != nil {
		return fmt.Errorf("query subscriptions failed: %w", err)
	}
	return nil
}

// Disconnect closes the connection, returning once the listener has handled
// the connection's last events.
//
// Channel mode: it also closes Messages() and Errors(); messages already
// buffered stay readable. Connect() after it fails with ClientClosed (code
// 2010): to stream again, create a new client.
//
// Callback mode (WithListener): the client stays usable and Connect() works
// again.
//
// Unlike Close(), it keeps the client: LastDisconnect(), IsClosed() and
// MessagesDroppedTotal() still read the connection that ended. Call Close()
// afterwards to release it.
func (sc *StreamingClient) Disconnect() {
	// Channels first: Disconnect waits for the listener to handle the last
	// events (#126), which a send blocked on a full channel nobody reads
	// would never let happen.
	sc.channel.Close()
	sc.client.Disconnect()
}

// Close disconnects, closes all channels and releases the client. Only the
// first call does the work and releases the client; a second or concurrent
// call returns nil at once without waiting for it, so calling Close() from a
// listener handler does not deadlock. After it, only LastDisconnect(),
// Close(), and draining Messages()/Errors() may be called.
//
// A call that returned early because a Close() was already in progress must
// wait for the first Close() to finish before relying on its result: until
// then other methods may succeed or panic. Called from a listener handler,
// the LastDisconnect() record does not include that disconnect, since Close()
// stores it before the Disconnected event is handled.
func (sc *StreamingClient) Close() error {
	sc.mu.Lock()
	if sc.closing {
		sc.mu.Unlock()
		return nil
	}
	sc.closing = true
	sc.mu.Unlock()

	sc.Disconnect()

	sc.mu.Lock()
	defer sc.mu.Unlock()
	sc.lastDisconnect = sc.client.LastDisconnect()
	sc.closed = true
	sc.client.Destroy()
	return nil
}
