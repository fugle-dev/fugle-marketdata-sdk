// ws_receive_modes_test.go - Channel mode and callback mode (WithListener),
// WithChannelBuffer and the non-blocking Errors() channel (#333).
//
// Run: CGO_ENABLED=1 go test -run ReceiveModes -short .

package marketdata_uniffi

import (
	"fmt"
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
}

func (l *recordingListener) OnConnected()                     { l.connected.Add(1) }
func (l *recordingListener) OnAuthenticated(dataJson *string) { l.authenticated.Add(1) }
func (l *recordingListener) OnMessage(message StreamMessage)  { l.messages.Add(1) }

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
	// The pre-#333 call shape NewFugleWebSocketClient(nil, opts...) still
	// compiles: nil is assignable to Option.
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
	waitUntil(t, func() bool { return listener.messages.Load() == 1 }, "OnMessage not called")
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
	ch := NewMessageChannel(4)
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
	ch := NewMessageChannel(4)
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
	ch := NewMessageChannel(1)
	l := &channelListener{ch: ch}
	var wg sync.WaitGroup
	for i := 0; i < 8; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for j := 0; j < 100; j++ {
				l.OnError(ErrorInfo{Message: "boom"})
			}
		}()
	}
	within(t, "concurrent senders", wg.Wait)
	ch.Close()
}
