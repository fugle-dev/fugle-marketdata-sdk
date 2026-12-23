// proxy_env_test.go - REST and WebSocket go through the proxy named in the
// environment.
//
// The environment is read once per process, so the client runs in a second
// run of the test binary started with its own. `proxied.test` resolves
// nowhere: a request reaches the loopback server only if the proxy received
// the name.
//
// Run: CGO_ENABLED=1 go test -run ProxyEnv -short .

package marketdata

import (
	"bufio"
	"encoding/base64"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"reflect"
	"strings"
	"sync"
	"testing"
)

const (
	proxyEnvChild = "MARKETDATA_PROXY_ENV_CHILD"
	proxyEnvURL   = "MARKETDATA_PROXY_ENV_URL"
)

// connectProxy opens every CONNECT tunnel to 127.0.0.1 and records the
// request line and Proxy-Authorization of each.
type connectProxy struct {
	listener net.Listener
	mu       sync.Mutex
	requests [][2]string
}

func newConnectProxy(t *testing.T) *connectProxy {
	t.Helper()
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("listen: %v", err)
	}
	p := &connectProxy{listener: listener}
	t.Cleanup(func() { _ = listener.Close() })
	go func() {
		for {
			conn, err := listener.Accept()
			if err != nil {
				return
			}
			go p.serve(conn)
		}
	}()
	return p
}

func (p *connectProxy) serve(client net.Conn) {
	defer client.Close()
	reader := bufio.NewReader(client)
	request, err := http.ReadRequest(reader)
	if err != nil {
		return
	}
	p.mu.Lock()
	p.requests = append(p.requests, [2]string{
		request.Method + " " + request.RequestURI,
		request.Header.Get("Proxy-Authorization"),
	})
	p.mu.Unlock()
	_, port, err := net.SplitHostPort(request.RequestURI)
	if err != nil {
		return
	}
	server, err := net.Dial("tcp", "127.0.0.1:"+port)
	if err != nil {
		return
	}
	defer server.Close()
	if _, err := client.Write([]byte("HTTP/1.1 200 Connection established\r\n\r\n")); err != nil {
		return
	}
	go func() { _, _ = io.Copy(server, reader) }()
	_, _ = io.Copy(client, server)
}

func (p *connectProxy) seen() [][2]string {
	p.mu.Lock()
	defer p.mu.Unlock()
	return append([][2]string(nil), p.requests...)
}

// runProxyEnvChild runs TestProxyEnvChild with only variables as its proxy
// variables.
func runProxyEnvChild(t *testing.T, kind, url string, variables ...string) {
	t.Helper()
	child := exec.Command(os.Args[0], "-test.run=^TestProxyEnvChild$", "-test.v")
	for _, entry := range os.Environ() {
		name, _, _ := strings.Cut(entry, "=")
		if !strings.HasSuffix(strings.ToLower(name), "_proxy") {
			child.Env = append(child.Env, entry)
		}
	}
	child.Env = append(child.Env, proxyEnvChild+"="+kind, proxyEnvURL+"="+url)
	child.Env = append(child.Env, variables...)
	out, err := child.CombinedOutput()
	if err != nil {
		t.Fatalf("child: %v\n%s", err, out)
	}
}

// TestProxyEnvChild is the client process of the tests below.
func TestProxyEnvChild(t *testing.T) {
	url := os.Getenv(proxyEnvURL)
	switch os.Getenv(proxyEnvChild) {
	case "rest":
		client, err := NewFugleRestClient(WithApiKey("the-key"), WithBaseUrl(url))
		if err != nil {
			t.Fatalf("NewFugleRestClient: %v", err)
		}
		defer client.Destroy()
		if _, err := client.Stock().Intraday().GetQuote("2330", nil); err != nil {
			t.Fatalf("GetQuote: %v", err)
		}
	case "websocket":
		client, err := NewFugleWebSocketClient(WithApiKey("the-key"), WithBaseUrl(url))
		if err != nil {
			t.Fatalf("NewFugleWebSocketClient: %v", err)
		}
		defer client.Close()
		if err := client.Connect(); err != nil {
			t.Fatalf("Connect: %v", err)
		}
	case "request-timeout":
		assertRequestTimesOut(t, url)
	default:
		t.Skip("run by the ProxyEnv tests")
	}
}

func assertOneTunnel(t *testing.T, proxy *connectProxy, serverURL string) {
	t.Helper()
	_, port, _ := net.SplitHostPort(serverURL[strings.Index(serverURL, "//")+2:])
	want := [][2]string{{
		"CONNECT proxied.test:" + port,
		"Basic " + base64.StdEncoding.EncodeToString([]byte("proxyuser:sekret@pass")),
	}}
	if got := proxy.seen(); !reflect.DeepEqual(got, want) {
		t.Fatalf("proxy saw %q, want %q", got, want)
	}
}

func proxyURL(proxy *connectProxy) string {
	return "http://proxyuser:sekret%40pass@" + proxy.listener.Addr().String()
}

func TestProxyEnv_RestGoesThroughTheProxy(t *testing.T) {
	proxy := newConnectProxy(t)
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{}`))
	}))
	defer srv.Close()

	url := strings.Replace(srv.URL, "127.0.0.1", "proxied.test", 1)
	runProxyEnvChild(t, "rest", url, "HTTP_PROXY="+proxyURL(proxy))
	assertOneTunnel(t, proxy, srv.URL)
}

func TestProxyEnv_WebSocketGoesThroughTheProxy(t *testing.T) {
	proxy := newConnectProxy(t)
	srv := newAuthFrameServer(t)

	url := strings.Replace(srv.url(), "127.0.0.1", "proxied.test", 1)
	runProxyEnvChild(t, "websocket", url, "http_proxy="+proxyURL(proxy))
	assertOneTunnel(t, proxy, srv.url())
}
