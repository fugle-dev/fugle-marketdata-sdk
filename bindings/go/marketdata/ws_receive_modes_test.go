// ws_receive_modes_test.go - Channel mode and callback mode (WithListener),
// WithChannelBuffer and the non-blocking Errors() channel (#333).
//
// Run: CGO_ENABLED=1 go test -run ReceiveModes -short .

package marketdata

import (
	"bytes"
	"fmt"
	"log"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

// recordingListener counts the events the callback mode hands over.
type recordingListener struct {
	mockListener
	connected     atomic.Int32
	authenticated atomic.Int32
	messages      atomic.Int32
	data          atomic.Int32
}

func (l *recordingListener) OnConnected()                     { l.connected.Add(1) }
func (l *recordingListener) OnAuthenticated(dataJson *string) { l.authenticated.Add(1) }

// OnMessage also receives the server's `authenticated` frame, queued after
// OnAuthenticated (#68), so data frames are counted on their own.
func (l *recordingListener) OnMessage(message StreamMessage) {
	l.messages.Add(1)
	if message.Event == "data" {
		l.data.Add(1)
	}
}

const testDataFrame = `{"event":"data","channel":"trades","symbol":"2330","id":"x","data":{"price":1}}`

func requireConfigError(t *testing.T, name string, err error) {
	t.Helper()
	if err == nil {
		t.Fatalf("%s: expected an error, got nil", name)
	}
	info, ok := ErrorInfoOf(err)
	if !ok {
		t.Fatalf("%s: expected an SDK error, got: %v", name, err)
	}
	if info.Code != 1004 {
		t.Errorf("%s: code = %d, want 1004", name, info.Code)
	}
}

func TestReceiveModes_NilOptionIsSkippedAndUsesChannelMode(t *testing.T) {
	srv := newAuthFrameServer(t)
	// The pre-#333 call shape that lists options one by one,
	// NewFugleWebSocketClient(nil, WithX(...)), still compiles: nil is
	// assignable to Option. NewFugleWebSocketClient(nil, opts...) does not
	// (nil is not an Option slice); it becomes opts....
	client, err := NewFugleWebSocketClient(nil, WithApiKey("the-key"), WithBaseUrl(srv.url()), nil)
	if err != nil {
		t.Fatalf("NewFugleWebSocketClient: %v", err)
	}
	defer client.Close()
	if client.listenerMode {
		t.Fatal("a nil option must leave channel mode")
	}
	if err := client.Connect(); err != nil {
		t.Fatalf("Connect: %v", err)
	}
	waitUntil(t, func() bool { return len(srv.authData()) == 1 }, "auth frame not received")
	select {
	case _, ok := <-client.Messages():
		if !ok {
			t.Fatal("Messages() closed in channel mode")
		}
	default:
	}
}

func TestReceiveModes_ListenerModeDeliversToListener(t *testing.T) {
	srv := newAuthFrameServer(t)
	listener := &recordingListener{}
	client, err := NewFugleWebSocketClient(WithApiKey("the-key"), WithBaseUrl(srv.url()), WithListener(listener))
	if err != nil {
		t.Fatalf("NewFugleWebSocketClient: %v", err)
	}
	defer client.Close()

	for name, closed := range map[string]func() bool{
		"Messages()": func() bool { _, ok := <-client.Messages(); return !ok },
		"Errors()":   func() bool { _, ok := <-client.Errors(); return !ok },
	} {
		within(t, name, func() {
			if !closed() {
				t.Errorf("%s must be closed in listener mode", name)
			}
		})
	}

	if err := client.Connect(); err != nil {
		t.Fatalf("Connect: %v", err)
	}
	waitUntil(t, func() bool { return listener.authenticated.Load() == 1 }, "OnAuthenticated not called")
	srv.sendToAll(testDataFrame)
	waitUntil(t, func() bool { return listener.data.Load() == 1 }, "OnMessage not called for the data frame")
	if listener.connected.Load() != 1 {
		t.Errorf("OnConnected called %d times, want 1", listener.connected.Load())
	}
}

func TestReceiveModes_ListenerModeReconnectsAfterDisconnectButNotAfterClose(t *testing.T) {
	srv := newAuthFrameServer(t)
	client, err := NewFugleWebSocketClient(WithApiKey("the-key"), WithBaseUrl(srv.url()), WithListener(&mockListener{}))
	if err != nil {
		t.Fatalf("NewFugleWebSocketClient: %v", err)
	}
	defer client.Close() // a no-op once the test has closed it

	if err := client.Connect(); err != nil {
		t.Fatalf("first Connect: %v", err)
	}
	waitUntil(t, func() bool { return len(srv.authData()) == 1 }, "first auth frame not received")
	within(t, "Disconnect", client.Disconnect)

	if err := client.Connect(); err != nil {
		t.Fatalf("Connect after Disconnect: %v", err)
	}
	waitUntil(t, func() bool { return len(srv.authData()) == 2 }, "second auth frame not received")

	within(t, "Close", func() { _ = client.Close() })
	err = client.Connect()
	if err == nil {
		t.Fatal("Connect after Close: expected an error")
	}
	if info, ok := ErrorInfoOf(err); !ok || info.Code != 2010 {
		t.Fatalf("Connect after Close: got %v, want code 2010", err)
	}
}

func TestReceiveModes_InvalidOptionCombinations(t *testing.T) {
	listener := &mockListener{}
	_, err := NewFugleWebSocketClient(WithApiKey("k"), WithListener(nil))
	requireConfigError(t, "WithListener(nil)", err)
	_, err = NewFugleWebSocketClient(WithApiKey("k"), WithChannelBuffer(0))
	requireConfigError(t, "WithChannelBuffer(0)", err)
	_, err = NewFugleWebSocketClient(WithApiKey("k"), WithChannelBuffer(-1))
	requireConfigError(t, "WithChannelBuffer(-1)", err)
	_, err = NewFugleWebSocketClient(WithApiKey("k"), WithListener(listener), WithChannelBuffer(5))
	requireConfigError(t, "WithListener then WithChannelBuffer", err)
	_, err = NewFugleWebSocketClient(WithApiKey("k"), WithChannelBuffer(5), WithListener(listener))
	requireConfigError(t, "WithChannelBuffer then WithListener", err)

	rest, err := NewFugleRestClient(WithApiKey("k"))
	if err != nil {
		t.Fatalf("NewFugleRestClient: %v", err)
	}
	requireConfigError(t, "RestClient.SetCredentialsWith(WithListener)", rest.SetCredentialsWith(WithListener(listener)))

	streaming, err := NewFugleWebSocketClient(WithApiKey("k"))
	if err != nil {
		t.Fatalf("NewFugleWebSocketClient: %v", err)
	}
	defer streaming.Close()
	requireConfigError(t, "StreamingClient.SetCredentialsWith(WithListener)", streaming.SetCredentialsWith(WithListener(listener)))

	// A listener whose dynamic type cannot be compared (a value with a map)
	// must be refused too, not panic in the config comparison.
	uncomparable := mapListener{mockListener: listener, tags: map[string]int{}}
	requireConfigError(t, "SetCredentialsWith(WithListener(uncomparable))", streaming.SetCredentialsWith(WithListener(uncomparable)))
}

// mapListener is a WebSocketListener value that == cannot compare.
type mapListener struct {
	*mockListener
	tags map[string]int
}

func TestReceiveModes_ChannelBufferOverflowIsCounted(t *testing.T) {
	srv := newAuthFrameServer(t)
	client, err := NewFugleWebSocketClient(
		WithApiKey("the-key"), WithBaseUrl(srv.url()),
		WithChannelBuffer(1), WithMessageBuffer(8),
	)
	if err != nil {
		t.Fatalf("NewFugleWebSocketClient: %v", err)
	}
	defer client.Close()
	if cap(client.Messages()) != 1 {
		t.Fatalf("cap(Messages()) = %d, want 1", cap(client.Messages()))
	}
	if err := client.Connect(); err != nil {
		t.Fatalf("Connect: %v", err)
	}
	waitUntil(t, func() bool { return len(srv.authData()) == 1 }, "auth frame not received")
	// Core acknowledges the auth frame asynchronously; keep pushing until
	// messages are delivered and then dropped.
	deadline := time.Now().Add(5 * time.Second)
	for client.MessagesDroppedTotal() == 0 && time.Now().Before(deadline) {
		for i := 0; i < 200; i++ {
			srv.sendToAll(testDataFrame)
		}
		time.Sleep(20 * time.Millisecond)
	}
	if client.MessagesDroppedTotal() == 0 {
		t.Fatal("no message dropped with Messages() unread and a queue of 8")
	}
}

func TestReceiveModes_UnreadErrorsNeverBlockMessages(t *testing.T) {
	ch := newMessageChannel(4)
	l := &channelListener{ch: ch}

	within(t, "25 OnError calls", func() {
		for i := 0; i < 25; i++ {
			l.OnError(ErrorInfo{Code: 3000, Message: fmt.Sprintf("e%d", i)})
		}
	})
	l.OnMessage(StreamMessage{Event: "data"})
	select {
	case msg := <-ch.Messages():
		if msg.Event != "data" {
			t.Fatalf("got %q, want data", msg.Event)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("OnMessage did not deliver after 25 unread errors")
	}

	if got := len(ch.Errors()); got != 10 {
		t.Fatalf("Errors() holds %d, want 10", got)
	}
	for i := 15; i < 25; i++ {
		err := <-ch.Errors()
		if want := fmt.Sprintf("e%d", i); err.Error() != want {
			t.Fatalf("error %d = %q, want %q (the newest 10 must remain)", i, err.Error(), want)
		}
	}
}

func TestReceiveModes_ReconnectFailedClosesWithFullErrors(t *testing.T) {
	ch := newMessageChannel(4)
	l := &channelListener{ch: ch}
	for i := 0; i < 10; i++ {
		l.OnError(ErrorInfo{Message: "old"})
	}

	within(t, "OnReconnectFailed", func() { l.OnReconnectFailed(3) })
	if !isClosed(ch) {
		t.Fatal("channel not closed after OnReconnectFailed with Errors() full")
	}
	var last error
	for err := range ch.Errors() {
		last = err
	}
	if last == nil || last.Error() != "all 3 reconnection attempts exhausted" {
		t.Fatalf("last error = %v, want the terminal reconnect failure", last)
	}
}

func TestReceiveModes_ConcurrentErrorSendersDoNotBlockOrPanic(t *testing.T) {
	ch := newMessageChannel(1)
	l := &channelListener{ch: ch}
	var wg sync.WaitGroup
	var sent atomic.Int32
	for i := 0; i < 8; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for j := 0; j < 1000; j++ {
				l.OnError(ErrorInfo{Message: "boom"})
				sent.Add(1)
			}
		}()
	}
	// Close while the senders are still running.
	waitUntil(t, func() bool { return sent.Load() >= 100 }, "senders did not start")
	within(t, "Close", ch.Close)
	within(t, "concurrent senders", wg.Wait)
}

// panickyListener panics in OnMessage, counts the other events and records
// the errors it is handed.
type panickyListener struct {
	mockListener
	connected atomic.Int32
	mu        sync.Mutex
	errs      []ErrorInfo
}

func (l *panickyListener) OnConnected()                    { l.connected.Add(1) }
func (l *panickyListener) OnMessage(message StreamMessage) { panic("boom from handler") }
func (l *panickyListener) OnError(info ErrorInfo) {
	l.mu.Lock()
	defer l.mu.Unlock()
	l.errs = append(l.errs, info)
}
func (l *panickyListener) errors() []ErrorInfo {
	l.mu.Lock()
	defer l.mu.Unlock()
	return append([]ErrorInfo(nil), l.errs...)
}

// fakeClock is a monotonic clock the test moves by hand.
type fakeClock struct{ now atomic.Int64 }

func (c *fakeClock) read() time.Duration     { return time.Duration(c.now.Load()) }
func (c *fakeClock) advance(d time.Duration) { c.now.Add(int64(d)) }

func TestGuardedListener_RecoversPanic(t *testing.T) {
	clock := &fakeClock{}
	p := &panickyListener{}
	g := &guardedListener{l: p, throttle: newReportThrottleWithClock(clock.read)}

	// 100 panics with the clock standing still: only the first is reported.
	for i := 0; i < 100; i++ {
		g.OnMessage(StreamMessage{})
	}
	errs := p.errors()
	if len(errs) != 1 {
		t.Fatalf("got %d OnError reports for 100 panics within 1s, want 1", len(errs))
	}
	first := errs[0]
	if first.Code != 3004 || first.SourceKind != ErrorSourceKindClient {
		t.Fatalf("report = code %d kind %v, want 3004 / Client", first.Code, first.SourceKind)
	}
	for _, want := range []string{"OnMessage", "boom from handler", "(1 in the last 1s)"} {
		if !strings.Contains(first.Message, want) {
			t.Fatalf("message %q lacks %q", first.Message, want)
		}
	}

	// Other methods keep being forwarded after a panic.
	g.OnConnected()
	if p.connected.Load() != 1 {
		t.Fatalf("OnConnected forwarded %d times after a panic, want 1", p.connected.Load())
	}

	// Just short of the interval: still suppressed.
	clock.advance(reportInterval - time.Nanosecond)
	g.OnMessage(StreamMessage{})
	if n := len(p.errors()); n != 1 {
		t.Fatalf("got %d reports before the interval elapsed, want 1", n)
	}

	// After the interval the next panic is reported. count is the number of
	// panics this report covers: the 99 suppressed ones, the 1 just before
	// and this one itself.
	clock.advance(time.Nanosecond)
	g.OnMessage(StreamMessage{})
	errs = p.errors()
	if len(errs) != 2 {
		t.Fatalf("got %d reports after the interval, want 2", len(errs))
	}
	if !strings.Contains(errs[1].Message, "(101 in the last 1s)") {
		t.Fatalf("second report %q should cover 101 panics", errs[1].Message)
	}
}

// panickyErrorListener panics in OnError as well as OnMessage.
type panickyErrorListener struct {
	mockListener
	onError atomic.Int32
}

func (l *panickyErrorListener) OnMessage(message StreamMessage) { panic("boom from handler") }
func (l *panickyErrorListener) OnError(info ErrorInfo) {
	l.onError.Add(1)
	panic("boom from OnError")
}

func TestGuardedListener_PanickingOnErrorIsLogged(t *testing.T) {
	var buf bytes.Buffer
	var mu sync.Mutex
	oldOut, oldFlags := log.Writer(), log.Flags()
	log.SetOutput(writerFunc(func(b []byte) (int, error) {
		mu.Lock()
		defer mu.Unlock()
		return buf.Write(b)
	}))
	defer func() { log.SetOutput(oldOut); log.SetFlags(oldFlags) }()

	p := &panickyErrorListener{}
	g := &guardedListener{l: p, throttle: newReportThrottleWithClock((&fakeClock{}).read)}

	// A panic in OnMessage is reported to OnError, which panics: logged.
	g.OnMessage(StreamMessage{})
	// A panic coming from the guard's own OnError is logged, not re-reported.
	g.OnError(ErrorInfo{Message: "x"})

	if n := p.onError.Load(); n != 2 {
		t.Fatalf("OnError called %d times, want 2 (one report, one direct)", n)
	}
	mu.Lock()
	out := buf.String()
	mu.Unlock()
	if strings.Count(out, "listener OnError panicked: boom from OnError") != 2 {
		t.Fatalf("log should hold two OnError panic lines: %q", out)
	}
	if strings.Contains(out, "goroutine ") {
		t.Fatalf("log should not carry a stack: %q", out)
	}
}

type writerFunc func([]byte) (int, error)

func (f writerFunc) Write(b []byte) (int, error) { return f(b) }

// closingListener calls client.Close() from OnDisconnected.
type closingListener struct {
	mockListener
	client        atomic.Pointer[StreamingClient]
	authenticated atomic.Int32
	disconnected  atomic.Int32
}

func (l *closingListener) OnAuthenticated(dataJson *string) { l.authenticated.Add(1) }
func (l *closingListener) OnDisconnected(willReconnect bool) {
	if c := l.client.Load(); c != nil {
		_ = c.Close()
	}
	l.disconnected.Add(1)
}

func TestReceiveModes_CloseFromHandlerWhileMainClosesDoesNotDeadlock(t *testing.T) {
	srv := newAuthFrameServer(t)
	l := &closingListener{}
	client, err := NewFugleWebSocketClient(WithApiKey("the-key"), WithBaseUrl(srv.url()), WithListener(l))
	if err != nil {
		t.Fatalf("NewFugleWebSocketClient: %v", err)
	}
	l.client.Store(client)
	if err := client.Connect(); err != nil {
		t.Fatalf("Connect: %v", err)
	}
	waitUntil(t, func() bool { return l.authenticated.Load() == 1 }, "OnAuthenticated not called")
	within(t, "Close", func() { _ = client.Close() })
	within(t, "second Close", func() { _ = client.Close() })
	waitUntil(t, func() bool { return l.disconnected.Load() >= 1 }, "OnDisconnected not called")
}

// afterCloseListener closes the client on the first data frame and then uses it in
// OnDisconnected, by when the client is released.
type afterCloseListener struct {
	mockListener
	client       atomic.Pointer[StreamingClient]
	disconnected atomic.Int32
	connected    atomic.Bool
	mu           sync.Mutex
	errs         []ErrorInfo
	subscribeErr error
}

func (l *afterCloseListener) OnError(info ErrorInfo) {
	l.mu.Lock()
	defer l.mu.Unlock()
	l.errs = append(l.errs, info)
}

// OnMessage closes the client on the data frame, which the test sends once
// Connect() has returned.
func (l *afterCloseListener) OnMessage(message StreamMessage) {
	if message.Event != "data" {
		return
	}
	if c := l.client.Load(); c != nil {
		_ = c.Close()
	}
}
func (l *afterCloseListener) OnDisconnected(willReconnect bool) {
	if c := l.client.Load(); c != nil {
		l.connected.Store(c.IsConnected())
		err := c.Subscribe("trades", "2330")
		l.mu.Lock()
		l.subscribeErr = err
		l.mu.Unlock()
	}
	l.disconnected.Add(1)
}

func TestReceiveModes_HandlerUsesClientAfterCloseDoesNotCrash(t *testing.T) {
	srv := newAuthFrameServer(t)
	l := &afterCloseListener{}
	client, err := NewFugleWebSocketClient(WithApiKey("the-key"), WithBaseUrl(srv.url()), WithListener(l))
	if err != nil {
		t.Fatalf("NewFugleWebSocketClient: %v", err)
	}
	l.client.Store(client)
	if err := client.Connect(); err != nil {
		t.Fatalf("Connect: %v", err)
	}
	srv.sendToAll(testDataFrame)
	waitUntil(t, func() bool { return l.disconnected.Load() >= 1 }, "OnDisconnected did not finish")
	within(t, "Close", func() { _ = client.Close() })
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.connected.Load() {
		t.Error("IsConnected() = true in OnDisconnected after Close")
	}
	if info, ok := ErrorInfoOf(l.subscribeErr); !ok || info.Code != 2010 {
		t.Errorf("Subscribe in OnDisconnected after Close: got %v, want code 2010", l.subscribeErr)
	}
	// A panic in the handler would be reported here as 3004.
	if len(l.errs) != 0 {
		t.Errorf("OnError called with %+v, want no error", l.errs)
	}
}

// slowListener is a callback-mode listener whose OnMessage is slower than the
// server sends, remembering the raw frame of the last message it received.
type slowListener struct {
	mockListener
	authenticated atomic.Int32
	mu            sync.Mutex
	lastRaw       string
}

func (l *slowListener) OnAuthenticated(dataJson *string) { l.authenticated.Add(1) }
func (l *slowListener) OnMessage(message StreamMessage) {
	time.Sleep(5 * time.Millisecond)
	l.mu.Lock()
	l.lastRaw = message.Raw
	l.mu.Unlock()
}
func (l *slowListener) last() string {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.lastRaw
}

// With DropOldest a slow reader loses the middle of a burst, not its end: the
// last message it receives is the last frame the server sent.
func TestReceiveModes_DropOldestKeepsTheLatestMessage(t *testing.T) {
	srv := newAuthFrameServer(t)
	listener := &slowListener{}
	client, err := NewFugleWebSocketClient(
		WithApiKey("the-key"), WithBaseUrl(srv.url()), WithListener(listener),
		WithMessageBuffer(4), WithMessageOverflow(MessageOverflowDropOldest),
	)
	if err != nil {
		t.Fatalf("NewFugleWebSocketClient: %v", err)
	}
	defer client.Close()
	if err := client.Connect(); err != nil {
		t.Fatalf("Connect: %v", err)
	}
	waitUntil(t, func() bool { return listener.authenticated.Load() == 1 }, "OnAuthenticated not called")

	const lastFrame = `{"event":"data","channel":"trades","symbol":"2330","id":"last","data":{"price":1}}`
	for i := 0; i < 300; i++ {
		srv.sendToAll(fmt.Sprintf(`{"event":"data","channel":"trades","symbol":"2330","id":"m%d","data":{"price":1}}`, i))
	}
	srv.sendToAll(lastFrame)

	waitUntil(t, func() bool { return strings.Contains(listener.last(), `"id":"last"`) },
		"the last frame the server sent never reached the listener")
	if client.MessagesDroppedTotal() == 0 {
		t.Fatal("no message dropped with a slow listener and a queue of 4")
	}
}
