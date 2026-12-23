package marketdata

import (
	"time"
)

// Option configures a client (REST or WebSocket)
type Option func(*clientConfig) error

// clientConfig holds configuration for both REST and WebSocket clients.
//
// When adding a field of interface type, handle it in credentialsFrom the way
// listener is handled: comparing structs panics on an uncomparable dynamic
// type.
type clientConfig struct {
	apiKey           string
	bearerToken      string
	sdkToken         string
	baseUrl          string
	endpoint         WebSocketEndpoint
	reconnect        *ReconnectConfig
	noReconnect      bool
	healthCheck      *HealthCheckConfig
	noHealthCheck    bool
	messageOverflow  *MessageOverflow
	messageBuffer    *uint32
	authTimeoutMs    *uint64
	messageMaxAgeMs  *uint64
	listener         WebSocketListener
	channelBuffer    *int
	requestTimeoutMs *uint64
}

// configError builds the ConfigError (code 1004) every invalid option
// reports; see ErrorInfoOf.
func configError(msg string) error {
	return NewMarketDataErrorConfigError(msg, ErrorInfo{
		Code:       1004,
		SourceKind: ErrorSourceKindClient,
		Message:    "Configuration error: " + msg,
	})
}

// MessageOverflow controls what happens to new WebSocket messages once the
// client's message queue holds MessageBuffer unread messages.
type MessageOverflow int

const (
	// MessageOverflowDropNewest discards new messages while the queue is
	// full, keeping earlier unread messages (default).
	MessageOverflowDropNewest MessageOverflow = iota
	// MessageOverflowUnbounded lets the queue grow without bound instead of
	// dropping messages.
	MessageOverflowUnbounded
	// MessageOverflowDropOldest discards the oldest unread message to make
	// room for a new one while the queue is full, so the reader always gets
	// the latest messages. The drop report (OnMessagesDropped) takes the
	// place of the discarded message in the queue.
	MessageOverflowDropOldest
)

// WithApiKey sets API key authentication.
//
// An empty or whitespace-only value counts as not provided; the client
// constructor rejects it unless another credential is given.
func WithApiKey(key string) Option {
	return func(cfg *clientConfig) error {
		cfg.apiKey = key
		return nil
	}
}

// WithBearerToken sets bearer token authentication.
//
// An empty or whitespace-only value counts as not provided; the client
// constructor rejects it unless another credential is given.
func WithBearerToken(token string) Option {
	return func(cfg *clientConfig) error {
		cfg.bearerToken = token
		return nil
	}
}

// WithSdkToken sets SDK token authentication.
//
// An empty or whitespace-only value counts as not provided; the client
// constructor rejects it unless another credential is given.
func WithSdkToken(token string) Option {
	return func(cfg *clientConfig) error {
		cfg.sdkToken = token
		return nil
	}
}

// WithBaseUrl sets a custom base URL, for both the REST and the WebSocket
// client. Give the host and path prefix without a version segment, with the
// scheme of the client: https:// for REST, wss:// for WebSocket.
func WithBaseUrl(url string) Option {
	return func(cfg *clientConfig) error {
		cfg.baseUrl = url
		return nil
	}
}

// WithRequestTimeout sets how long a REST request may take in all (default:
// 30s): from the call to the last byte of the response, with the host name
// lookup, a proxy, redirects and the automatic resend. A request that takes
// longer fails with a timeout error (code 3001). Must be at least one
// millisecond (core takes it in milliseconds), otherwise a ConfigError (code
// 1004). REST only: NewFugleWebSocketClient returns a ConfigError for it.
func WithRequestTimeout(d time.Duration) Option {
	return func(cfg *clientConfig) error {
		if d < time.Millisecond {
			return configError("request timeout must be at least one millisecond")
		}
		ms := uint64(d / time.Millisecond)
		cfg.requestTimeoutMs = &ms
		return nil
	}
}

// WithEndpoint sets WebSocket endpoint (default: Stock)
func WithEndpoint(ep WebSocketEndpoint) Option {
	return func(cfg *clientConfig) error {
		cfg.endpoint = ep
		return nil
	}
}

// WithReconnect tunes auto-reconnect for the WebSocket client. The client
// auto-reconnects without it too; see WithoutReconnect to turn it off.
// Between WithReconnect and WithoutReconnect, the last one given wins.
func WithReconnect(reconnect ReconnectConfig) Option {
	return func(cfg *clientConfig) error {
		cfg.reconnect = &reconnect
		cfg.noReconnect = false
		return nil
	}
}

// WithoutReconnect turns auto-reconnect off: once the connection drops the
// client stays closed until Connect is called again.
func WithoutReconnect() Option {
	return func(cfg *clientConfig) error {
		cfg.reconnect = nil
		cfg.noReconnect = true
		return nil
	}
}

// WithHealthCheck tunes liveness detection for the WebSocket client. The
// client detects a dead connection without it too; see WithoutHealthCheck to
// turn detection off. Between WithHealthCheck and WithoutHealthCheck, the
// last one given wins.
func WithHealthCheck(healthCheck HealthCheckConfig) Option {
	return func(cfg *clientConfig) error {
		cfg.healthCheck = &healthCheck
		cfg.noHealthCheck = false
		return nil
	}
}

// WithoutHealthCheck turns liveness detection off: a connection that goes
// silent without closing is not declared dead, so it is not reconnected.
func WithoutHealthCheck() Option {
	return func(cfg *clientConfig) error {
		cfg.healthCheck = nil
		cfg.noHealthCheck = true
		return nil
	}
}

// WithMessageOverflow sets what happens to new WebSocket messages once the
// message queue is full (default: MessageOverflowDropNewest; see
// MessageOverflowDropOldest and MessageOverflowUnbounded for the others).
func WithMessageOverflow(overflow MessageOverflow) Option {
	return func(cfg *clientConfig) error {
		switch overflow {
		case MessageOverflowDropNewest, MessageOverflowUnbounded, MessageOverflowDropOldest:
		default:
			return configError("invalid message overflow policy")
		}
		cfg.messageOverflow = &overflow
		return nil
	}
}

// WithMessageBuffer sets how many unread WebSocket messages the client's
// message queue holds before the overflow policy kicks in (default: 4096).
func WithMessageBuffer(n int) Option {
	return func(cfg *clientConfig) error {
		if n <= 0 {
			return configError("message buffer must be greater than zero")
		}
		buffer := uint32(n)
		cfg.messageBuffer = &buffer
		return nil
	}
}

// WithAuthTimeout sets how long the WebSocket auth handshake may take once
// the connection is open, from the auth frame being sent until the server's
// verdict (default: 10s). It applies to the first Connect and to every
// reconnect; elapsing it fails the attempt with a timeout error (code 3001).
// Must be at least one millisecond (core takes it in milliseconds). The
// server itself allows 60 seconds.
func WithAuthTimeout(d time.Duration) Option {
	return func(cfg *clientConfig) error {
		if d < time.Millisecond {
			return configError("auth timeout must be at least one millisecond")
		}
		ms := uint64(d / time.Millisecond)
		cfg.authTimeoutMs = &ms
		return nil
	}
}

// WithMessageMaxAge sets how long an unread WebSocket message may wait in the
// client's message queue (default: no limit). When the next message arrives,
// unread messages older than d are dropped and counted like any other drop.
// It works with every overflow policy, including MessageOverflowUnbounded.
//
// It only covers the client's message queue: messages already moved into
// Messages() are not dropped, so keep WithChannelBuffer small when relying on
// it. Must be at least one millisecond (core takes it in milliseconds).
func WithMessageMaxAge(d time.Duration) Option {
	return func(cfg *clientConfig) error {
		if d < time.Millisecond {
			return configError("message max age must be at least one millisecond")
		}
		ms := uint64(d / time.Millisecond)
		cfg.messageMaxAgeMs = &ms
		return nil
	}
}

// WithListener delivers WebSocket events to l (callback mode) instead of the
// Messages() and Errors() channels, which come back already closed. It is
// exclusive with WithChannelBuffer; combining them is a ConfigError (code
// 1004), as is a nil l.
//
// l runs on SDK threads, and may be called from more than one at once (a
// Connect() right after a Disconnect() from a handler, or retried right
// after a failed one, can overlap the previous connection's last events), so make it safe for
// concurrent use and do not block. When handlers are too slow, core drops
// messages according to WithMessageBuffer and WithMessageOverflow and counts
// them (MessagesDroppedTotal).
//
// To end the connection from a handler use Disconnect(). Close() works too,
// but afterwards the same handler may still receive that connection's final
// OnDisconnected, where methods returning an error return ClientClosed (code
// 2010).
//
// A panic in a handler is recovered by the SDK and reported to OnError as
// code 3004 CALLBACK_FAILED, at most once a second (an OnError that panics is
// logged); that event is lost and later events are delivered as usual.
//
// Only an untyped nil is caught: a typed nil such as (*T)(nil) is not.
func WithListener(l WebSocketListener) Option {
	return func(cfg *clientConfig) error {
		if l == nil {
			return configError("listener must not be nil")
		}
		cfg.listener = l
		return nil
	}
}

// WithChannelBuffer sets the capacity of the Messages() channel (default:
// 100). It does not affect Errors(), which always holds 10. Must be greater
// than zero, otherwise a ConfigError (code 1004). It has no effect in callback
// mode, so combining it with WithListener is a ConfigError.
func WithChannelBuffer(n int) Option {
	return func(cfg *clientConfig) error {
		if n <= 0 {
			return configError("channel buffer must be greater than zero")
		}
		cfg.channelBuffer = &n
		return nil
	}
}

// SubscribeOption configures a StreamingClient Subscribe or Unsubscribe call
type SubscribeOption func(*subscribeConfig)

type subscribeConfig struct {
	afterHours     *bool
	intradayOddLot *bool
}

// WithAfterHours selects the after-hours (盤後) session. FutOpt endpoint only:
// on the Stock endpoint, Subscribe and Unsubscribe return error 1005.
func WithAfterHours(afterHours bool) SubscribeOption {
	return func(cfg *subscribeConfig) {
		cfg.afterHours = &afterHours
	}
}

// WithIntradayOddLot selects the intraday odd-lot (盤中零股) session. Stock
// endpoint only: on the FutOpt endpoint, Subscribe and Unsubscribe return
// error 1005.
func WithIntradayOddLot(intradayOddLot bool) SubscribeOption {
	return func(cfg *subscribeConfig) {
		cfg.intradayOddLot = &intradayOddLot
	}
}

// subscribeOptions builds the *SubscribeOptions record opts set, nil if none
// does.
func subscribeOptions(opts []SubscribeOption) *SubscribeOptions {
	var cfg subscribeConfig
	for _, opt := range opts {
		opt(&cfg)
	}
	if cfg.afterHours == nil && cfg.intradayOddLot == nil {
		return nil
	}
	return &SubscribeOptions{
		AfterHours:     cfg.afterHours,
		IntradayOddLot: cfg.intradayOddLot,
	}
}

// Bool returns a pointer to v, for use as a *Params record field literal,
// e.g. &StockTradesParams{OddLot: Bool(true)}.
func Bool(v bool) *bool {
	return &v
}

// String returns a pointer to v, for use as a *Params record field literal.
func String(v string) *string {
	return &v
}

// Uint32 returns a pointer to v, for use as a *Params record field literal.
func Uint32(v uint32) *uint32 {
	return &v
}

// Float64 returns a pointer to v, for use as a *Params record field literal.
func Float64(v float64) *float64 {
	return &v
}
