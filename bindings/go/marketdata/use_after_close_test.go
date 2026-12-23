// use_after_close_test.go - calling a client that has been closed or
// destroyed returns ClientClosed (2010) or a plain value instead of
// panicking, also when the call races Close() / Destroy() (#440).
//
// Run: CGO_ENABLED=1 go test -race -run UseAfterClose -short .

package marketdata

import (
	"fmt"
	"math"
	"reflect"
	"strings"
	"sync"
	"testing"
	"time"
)

// noPanic runs f and reports a panic as a test error, so one panicking method
// does not hide the others.
func noPanic(t *testing.T, what string, f func()) {
	t.Helper()
	defer func() {
		if r := recover(); r != nil {
			t.Errorf("%s panicked: %v", what, r)
		}
	}()
	f()
}

func isClientClosed(err error) bool {
	info, ok := ErrorInfoOf(err)
	return ok && info.Code == 2010 && info.SourceKind == ErrorSourceKindClient
}

// streamingErrorCalls are the StreamingClient methods that return an error.
func streamingErrorCalls(c *StreamingClient) map[string]func() error {
	return map[string]func() error{
		"Connect":            c.Connect,
		"Subscribe":          func() error { return c.Subscribe("trades", "2330") },
		"SubscribeMany":      func() error { return c.SubscribeMany("trades", []string{"2330", "2317"}) },
		"Unsubscribe":        func() error { return c.Unsubscribe("trades", "2330") },
		"UnsubscribeMany":    func() error { return c.UnsubscribeMany("trades", []string{"2330", "2317"}) },
		"UnsubscribeIds":     func() error { return c.UnsubscribeIds("id") },
		"QuerySubscriptions": c.QuerySubscriptions,
		"Ping":               func() error { return c.Ping(nil) },
		"MeasureLatency":     func() error { _, err := c.MeasureLatency(nil); return err },
		"URL":                func() error { _, err := c.URL(); return err },
		"SetCredentials":     func() error { return c.SetCredentials(CredentialsRecord{ApiKey: String("k")}) },
		"SetCredentialsWith": func() error { return c.SetCredentialsWith(WithApiKey("k")) },
	}
}

func TestUseAfterClose_StreamingClient(t *testing.T) {
	for _, connect := range []bool{true, false} {
		t.Run(fmt.Sprintf("connected=%v", connect), func(t *testing.T) {
			srv := newAuthFrameServer(t)
			client, err := NewFugleWebSocketClient(WithApiKey("the-key"), WithBaseUrl(srv.url()))
			if err != nil {
				t.Fatalf("NewFugleWebSocketClient: %v", err)
			}
			if connect {
				if err := client.Connect(); err != nil {
					t.Fatalf("Connect: %v", err)
				}
			}
			within(t, "Close", func() { _ = client.Close() })

			for name, call := range streamingErrorCalls(client) {
				noPanic(t, name, func() {
					if err := call(); !isClientClosed(err) {
						t.Errorf("%s after Close: got %v, want ClientClosed 2010", name, err)
					}
				})
			}
			noPanic(t, "IsConnected", func() {
				if client.IsConnected() {
					t.Error("IsConnected() = true after Close")
				}
			})
			noPanic(t, "IsClosed", func() {
				if !client.IsClosed() {
					t.Error("IsClosed() = false after Close")
				}
			})
			noPanic(t, "MessagesDroppedTotal", func() {
				if n := client.MessagesDroppedTotal(); n != 0 {
					t.Errorf("MessagesDroppedTotal() = %d after Close, want 0: nothing was dropped", n)
				}
			})
			noPanic(t, "Disconnect", client.Disconnect)
			if _, ok := <-client.Errors(); ok {
				t.Error("Errors() not closed after Close")
			}
		})
	}
}

func TestUseAfterClose_MessagesDroppedTotalKeepsTheLastCount(t *testing.T) {
	srv := newAuthFrameServer(t)
	client, err := NewFugleWebSocketClient(
		WithApiKey("the-key"), WithBaseUrl(srv.url()),
		WithChannelBuffer(1), WithMessageBuffer(8),
	)
	if err != nil {
		t.Fatalf("NewFugleWebSocketClient: %v", err)
	}
	defer client.Close()
	if err := client.Connect(); err != nil {
		t.Fatalf("Connect: %v", err)
	}
	deadline := time.Now().Add(5 * time.Second)
	for client.MessagesDroppedTotal() == 0 && time.Now().Before(deadline) {
		for i := 0; i < 200; i++ {
			srv.sendToAll(testDataFrame)
		}
		time.Sleep(20 * time.Millisecond)
	}
	within(t, "Disconnect", client.Disconnect)
	want := client.MessagesDroppedTotal()
	if want == 0 {
		t.Fatal("no message dropped with Messages() unread and a queue of 8")
	}
	within(t, "Close", func() { _ = client.Close() })
	noPanic(t, "MessagesDroppedTotal", func() {
		if got := client.MessagesDroppedTotal(); got != want {
			t.Fatalf("MessagesDroppedTotal() after Close = %d, want the last count %d", got, want)
		}
	})
}

// Every method is called in a loop while Close() runs. A call either works,
// fails as it would on an open client, or returns 2010; from Close()
// returning on it is always 2010.
func TestUseAfterClose_StreamingClientConcurrentWithClose(t *testing.T) {
	for round := 0; round < 10; round++ {
		srv := newAuthFrameServer(t)
		client, err := NewFugleWebSocketClient(WithApiKey("the-key"), WithBaseUrl(srv.url()))
		if err != nil {
			t.Fatalf("NewFugleWebSocketClient: %v", err)
		}
		if err := client.Connect(); err != nil {
			t.Fatalf("Connect: %v", err)
		}

		closed := make(chan struct{})
		var wg sync.WaitGroup
		// loop calls f until Close() has returned, then once more.
		loop := func(name string, f func(afterClose bool)) {
			wg.Add(1)
			go func() {
				defer wg.Done()
				noPanic(t, name, func() {
					for {
						select {
						case <-closed:
							f(true)
							return
						default:
							f(false)
						}
					}
				})
			}()
		}
		for name, call := range streamingErrorCalls(client) {
			loop(name, func(afterClose bool) {
				if err := call(); afterClose && !isClientClosed(err) {
					t.Errorf("%s after Close: got %v, want ClientClosed 2010", name, err)
				}
			})
		}
		loop("queries", func(afterClose bool) {
			connected, isClosed := client.IsConnected(), client.IsClosed()
			client.MessagesDroppedTotal()
			client.LastDisconnect()
			if afterClose && (connected || !isClosed) {
				t.Errorf("after Close: IsConnected() = %v, IsClosed() = %v", connected, isClosed)
			}
		})
		// Only in some rounds: it ends the connection at once, and the other
		// calls should mostly race Close() on a live one.
		if round%3 == 2 {
			loop("Disconnect", func(bool) { client.Disconnect() })
		}

		time.Sleep(time.Duration(round) * time.Millisecond)
		within(t, "Close", func() { _ = client.Close() })
		close(closed)
		within(t, "callers", wg.Wait)
	}
}

// Connect() racing Close() never leaves a connection behind: Close() may
// return while Connect() is still opening one.
func TestUseAfterClose_ConnectConcurrentWithClose(t *testing.T) {
	for _, listenerMode := range []bool{false, true} {
		t.Run(fmt.Sprintf("listenerMode=%v", listenerMode), func(t *testing.T) {
			srv := newAuthFrameServer(t)
			for round := 0; round < 60; round++ {
				opts := []Option{WithApiKey("the-key"), WithBaseUrl(srv.url())}
				if listenerMode {
					opts = append(opts, WithListener(&mockListener{}))
				}
				client, err := NewFugleWebSocketClient(opts...)
				if err != nil {
					t.Fatalf("NewFugleWebSocketClient: %v", err)
				}
				var wg sync.WaitGroup
				start := make(chan struct{})
				wg.Add(2)
				go func() {
					defer wg.Done()
					<-start
					noPanic(t, "Connect", func() {
						if err := client.Connect(); err != nil && !isClientClosed(err) {
							t.Errorf("Connect: got %v, want nil or ClientClosed 2010", err)
						}
					})
				}()
				go func() {
					defer wg.Done()
					<-start
					time.Sleep(time.Duration(round%20) * 50 * time.Microsecond)
					noPanic(t, "Close", func() { _ = client.Close() })
				}()
				close(start)
				within(t, "Connect and Close", wg.Wait)
				if n := client.client.ffiObject.callCounter.Load(); n != -1 {
					t.Errorf("client not freed after Connect and Close: call counter = %d, want -1", n)
				}
				noPanic(t, "IsConnected", func() {
					if client.IsConnected() {
						t.Error("IsConnected() = true after Close")
					}
				})
			}
			waitUntil(t, func() bool { return srv.openConnections() == 0 }, "a connection outlived Close()")
		})
	}
}

// openConnections counts the accepted connections serve has not finished with.
func (s *authFrameServer) openConnections() int {
	s.mu.Lock()
	defer s.mu.Unlock()
	open := 0
	for _, conn := range s.conns {
		if conn.SetDeadline(time.Time{}) == nil { // fails once closed
			open++
		}
	}
	return open
}

// checkGenerated calls every method but Destroy on a destroyed generated
// object, following the objects it returns. The generated layer has about 90
// of them, so they are found by reflection, not listed.
func checkGenerated(t *testing.T, path string, object reflect.Value) int {
	t.Helper()
	checked := 0
	typ := object.Type()
	for i := 0; i < typ.NumMethod(); i++ {
		method := typ.Method(i)
		if method.Name == "Destroy" || method.Name == "SetCredentialsWith" /* variadic, checked on its own */ {
			continue
		}
		name := path + "." + method.Name
		checked++
		noPanic(t, name, func() {
			fn := object.Method(i)
			args := make([]reflect.Value, fn.Type().NumIn())
			for j := range args {
				args[j] = reflect.Zero(fn.Type().In(j))
			}
			results := fn.Call(args)
			if len(results) == 0 {
				return
			}
			last := results[len(results)-1]
			if fn.Type().Out(len(results)-1).Name() == "error" {
				if err, _ := last.Interface().(error); !isClientClosed(err) {
					t.Errorf("%s: got %v, want ClientClosed 2010", name, err)
				}
				results = results[:len(results)-1]
			}
			for _, result := range results {
				_, isRecord := result.Interface().(*DisconnectInfo)
				if result.Kind() == reflect.Pointer && !isRecord {
					// A sub-client: usable in a chain, and closed as well.
					if result.IsNil() {
						t.Errorf("%s returned nil", name)
						return
					}
					checked += checkGenerated(t, name+"()", result)
					noPanic(t, name+"().Destroy", func() { result.MethodByName("Destroy").Call(nil) })
				} else if name == "WebSocketClient.IsClosed" {
					if !result.Bool() {
						t.Errorf("%s = false, want true", name)
					}
				} else if !result.IsZero() {
					t.Errorf("%s = %v, want the zero value", name, result)
				}
			}
		})
	}
	return checked
}

func newUnusedRestClient(t *testing.T) *RestClient {
	t.Helper()
	client, err := NewFugleRestClient(WithApiKey("the-key"), WithBaseUrl("http://127.0.0.1:1"))
	if err != nil {
		t.Fatalf("NewFugleRestClient: %v", err)
	}
	return client
}

func TestUseAfterClose_RestClientAfterDestroy(t *testing.T) {
	client := newUnusedRestClient(t)
	client.Destroy()
	client.Destroy() // a no-op

	if n := checkGenerated(t, "RestClient", reflect.ValueOf(client)); n < 77 {
		t.Errorf("only %d methods checked, want the whole REST surface (77 when this was written)", n)
	}
	noPanic(t, "SetCredentialsWith", func() {
		if err := client.SetCredentialsWith(WithApiKey("k")); !isClientClosed(err) {
			t.Errorf("SetCredentialsWith: got %v, want ClientClosed 2010", err)
		}
	})
	noPanic(t, "chain", func() {
		if _, err := client.Stock().Intraday().GetQuote("2330", nil); !isClientClosed(err) {
			t.Errorf("Stock().Intraday().GetQuote(): got %v, want ClientClosed 2010", err)
		}
	})
}

// A sub-client taken before Destroy() holds its own reference and keeps
// working; destroying it closes only itself.
func TestUseAfterClose_SubClientTakenBeforeDestroyKeepsWorking(t *testing.T) {
	client := newUnusedRestClient(t)
	stock := client.Stock()
	client.Destroy()

	if stock.BaseUrl() == "" {
		t.Error("Stock() taken before Destroy() lost its base URL")
	}
	_, err := stock.Intraday().QuoteSync("2330", nil)
	if err == nil || isClientClosed(err) {
		t.Errorf("QuoteSync: got %v, want the connection error of an open client", err)
	}
	stock.Destroy()
	noPanic(t, "StockClient", func() { checkGenerated(t, "StockClient", reflect.ValueOf(stock)) })
}

func TestUseAfterClose_GeneratedWebSocketClientAfterDestroy(t *testing.T) {
	client := newListenerClient(t, newAuthFrameServer(t), &mockListener{})
	client.Destroy()
	checkGenerated(t, "WebSocketClient", reflect.ValueOf(client))
}

func TestUseAfterClose_RestClientConcurrentWithDestroy(t *testing.T) {
	for round := 0; round < 100; round++ {
		client := newUnusedRestClient(t)
		var wg sync.WaitGroup
		destroyed := make(chan struct{})
		for i := 0; i < 4; i++ {
			wg.Add(1)
			go func() {
				defer wg.Done()
				noPanic(t, "RestClient", func() {
					for {
						select {
						case <-destroyed:
							if err := client.SetCredentials(CredentialsRecord{ApiKey: String("k")}); !isClientClosed(err) {
								t.Errorf("SetCredentials after Destroy: got %v, want ClientClosed 2010", err)
							}
							return
						default:
							client.BaseUrl()
							client.Stock().Intraday().Destroy()
							_ = client.SetCredentials(CredentialsRecord{ApiKey: String("k")})
						}
					}
				})
			}()
		}
		time.Sleep(time.Duration(round%5) * 20 * time.Microsecond)
		client.Destroy()
		close(destroyed)
		within(t, "callers", wg.Wait)
	}
}

// A closed client is reported before an invalid option: retrying with valid
// options would not help.
func TestUseAfterClose_SetCredentialsWithInvalidOptions(t *testing.T) {
	rest := newUnusedRestClient(t)
	streaming, err := NewFugleWebSocketClient(WithApiKey("the-key"))
	if err != nil {
		t.Fatalf("NewFugleWebSocketClient: %v", err)
	}
	set := map[string]func(...Option) error{
		"RestClient":      rest.SetCredentialsWith,
		"StreamingClient": streaming.SetCredentialsWith,
	}
	invalid := map[string][]Option{
		"no option":       nil,
		"other option":    {WithApiKey("k"), WithBaseUrl("ws://elsewhere")},
		"two credentials": {WithApiKey("k"), WithSdkToken("t")},
	}
	check := func(state string, ok func(error) bool, want string) {
		for client, call := range set {
			for name, opts := range invalid {
				if err := call(opts...); !ok(err) {
					t.Errorf("%s %s, %s: got %v, want %s", state, client, name, err, want)
				}
			}
		}
	}
	check("open", func(err error) bool {
		info, ok := ErrorInfoOf(err)
		return ok && info.Code == 1004
	}, "ConfigError 1004")
	rest.Destroy()
	_ = streaming.Close()
	check("closed", isClientClosed, "ClientClosed 2010")
}

// Only "already released" became an error: other panics still surface.
func TestUseAfterClose_OtherPanicsStillSurface(t *testing.T) {
	client := newUnusedRestClient(t)
	defer client.Destroy()
	client.ffiObject.callCounter.Store(math.MaxInt64)
	defer client.ffiObject.callCounter.Store(0)
	defer func() {
		if r := recover(); r == nil || !strings.Contains(fmt.Sprint(r), "call counter would overflow") {
			t.Errorf("recovered %v, want the call counter overflow panic", r)
		}
	}()
	client.BaseUrl()
}
