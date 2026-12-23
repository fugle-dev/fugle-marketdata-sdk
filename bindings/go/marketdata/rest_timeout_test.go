// rest_timeout_test.go - WithRequestTimeout limits a whole REST request
// (#444).
//
// Run: CGO_ENABLED=1 go test -run RequestTimeout -short .

package marketdata

import (
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

// newSilentServer accepts connections and never answers. The function it
// returns gives the head of the first request.
func newSilentServer(t *testing.T) (address string, received func() string) {
	t.Helper()
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("listen: %v", err)
	}
	first := make(chan string, 1)
	go func() {
		conn, err := listener.Accept()
		if err != nil {
			return
		}
		// The request comes in several writes.
		head := ""
		buffer := make([]byte, 256)
		for err == nil && !strings.HasSuffix(head, "\r\n\r\n") {
			var n int
			n, err = conn.Read(buffer)
			head += string(buffer[:n])
		}
		first <- head
		// Held open until the client gives up.
		for err == nil {
			_, err = conn.Read(buffer)
		}
		_ = conn.Close()
	}()
	t.Cleanup(func() { _ = listener.Close() })
	return listener.Addr().String(), func() string {
		select {
		case got := <-first:
			return got
		case <-time.After(5 * time.Second):
			return ""
		}
	}
}

func assertRequestTimesOut(t *testing.T, baseUrl string) {
	t.Helper()
	client, err := NewFugleRestClient(WithApiKey("k"), WithBaseUrl(baseUrl), WithRequestTimeout(time.Second))
	if err != nil {
		t.Fatalf("NewFugleRestClient: %v", err)
	}
	defer client.Destroy()
	start := time.Now()
	_, err = client.Stock().Intraday().GetQuote("2330", nil)
	took := time.Since(start)
	if info, ok := ErrorInfoOf(err); !ok || info.Code != 3001 {
		t.Fatalf("want code 3001, got %v", err)
	}
	if took < 900*time.Millisecond || took > 10*time.Second {
		t.Errorf("took %v, want about 1s", took)
	}
}

func TestRequestTimeout(t *testing.T) {
	address, received := newSilentServer(t)
	assertRequestTimesOut(t, "http://"+address)
	if got := received(); !strings.HasPrefix(got, "GET /v1.0/stock/intraday/quote/2330 ") {
		t.Errorf("server got %q", got)
	}
}

// The proxy variables are read once per process, so the client runs in a
// second run of the test binary, as in proxy_env_test.go.
func TestRequestTimeout_ProxyThatDoesNotAnswer(t *testing.T) {
	address, received := newSilentServer(t)
	runProxyEnvChild(t, "request-timeout", "http://proxied.test:8080", "HTTP_PROXY=http://"+address)
	if got := received(); !strings.HasPrefix(got, "CONNECT proxied.test:8080 ") {
		t.Errorf("proxy got %q", got)
	}
}

func TestRequestTimeout_SlowAnswerWithinIt(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		time.Sleep(1200 * time.Millisecond)
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{}`))
	}))
	defer srv.Close()
	for name, options := range map[string][]Option{
		"default": nil,
		"longer":  {WithRequestTimeout(10 * time.Second)},
	} {
		t.Run(name, func(t *testing.T) {
			client, err := NewFugleRestClient(append(options, WithApiKey("k"), WithBaseUrl(srv.URL))...)
			if err != nil {
				t.Fatalf("NewFugleRestClient: %v", err)
			}
			defer client.Destroy()
			if _, err := client.Stock().Intraday().GetQuote("2330", nil); err != nil {
				t.Errorf("GetQuote: %v", err)
			}
		})
	}
}

func assertRequestTimeoutConfigError(t *testing.T, err error) {
	t.Helper()
	if info, ok := ErrorInfoOf(err); !ok || info.Code != 1004 {
		t.Errorf("want code 1004, got %v", err)
	}
}

func TestRequestTimeout_BelowOneMillisecond(t *testing.T) {
	for _, d := range []time.Duration{0, -time.Second, time.Millisecond - 1} {
		client, err := NewFugleRestClient(WithApiKey("k"), WithRequestTimeout(d))
		if client != nil {
			t.Errorf("WithRequestTimeout(%v) made a client", d)
		}
		assertRequestTimeoutConfigError(t, err)
	}
	for _, d := range []time.Duration{time.Millisecond, 1<<63 - 1} {
		client, err := NewFugleRestClient(WithApiKey("k"), WithRequestTimeout(d))
		if err != nil {
			t.Fatalf("WithRequestTimeout(%v): %v", d, err)
		}
		client.Destroy()
	}
}

func TestRequestTimeout_IsNotForWebSocket(t *testing.T) {
	_, err := NewFugleWebSocketClient(WithApiKey("k"), WithRequestTimeout(time.Second))
	assertRequestTimeoutConfigError(t, err)
}
