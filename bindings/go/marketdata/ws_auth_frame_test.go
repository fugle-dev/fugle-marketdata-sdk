// ws_auth_frame_test.go - the auth frame carries each credential in its own
// field (#91).
//
// The server reads `apikey`, `token` or `sdkToken` and rejects a frame with
// more than one. Bearer and SDK tokens used to be refused outright.
//
// Run: CGO_ENABLED=1 go test -run AuthFrame -short .

package marketdata

import (
	"bufio"
	"crypto/sha1"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"reflect"
	"regexp"
	"strings"
	"sync"
	"testing"
)

func TestWebSocketAuthFrame_CredentialInItsField(t *testing.T) {
	cases := []struct {
		name     string
		option   Option
		expected map[string]any
	}{
		{"WithApiKey", WithApiKey("the-key"), map[string]any{"apikey": "the-key"}},
		{"WithBearerToken", WithBearerToken("the-token"), map[string]any{"token": "the-token"}},
		{"WithSdkToken", WithSdkToken("the-sdk-token"), map[string]any{"sdkToken": "the-sdk-token"}},
	}

	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			srv := newAuthFrameServer(t)

			client, err := NewFugleWebSocketClient(tc.option, WithBaseUrl(srv.url()))
			if err != nil {
				t.Fatalf("NewFugleWebSocketClient: %v", err)
			}
			if err := client.Connect(); err != nil {
				t.Fatalf("Connect: %v", err)
			}
			_ = client.Close()

			got := srv.authData()
			if len(got) != 1 || !reflect.DeepEqual(got[0], tc.expected) {
				t.Fatalf("auth data = %v, want [%v]", got, tc.expected)
			}
		})
	}
}

// authFrameServer is a loopback WebSocket server on the standard library
// alone: it records the `data` of every auth frame and acks it, and records
// every other text frame as is, save that the `requestId` of a subscribe is
// checked and taken out (see takeRequestID). dropConnections cuts the open connections
// without a Close frame; closeConnections closes them with one.
type authFrameServer struct {
	srv    *httptest.Server
	mu     sync.Mutex
	auth   []map[string]any
	others []string
	conns  []net.Conn
	// closed holds the connections closeConnections sent a Close on, so the
	// client's answering Close is not answered again.
	closed map[net.Conn]bool
	// ackSubscribes answers each single-symbol subscribe with a subscribed
	// ack whose id is "id-<channel>-<symbol>[-ah]".
	ackSubscribes bool
	// refuseSubscribes answers each subscribe with error 1001, echoing its
	// requestId, as at the account's subscription limit.
	refuseSubscribes bool
	// requiredCredential, when set, rejects every auth frame whose apikey,
	// token or sdkToken is not it, as the server does (error 1000).
	requiredCredential string
}

// requireCredential rejects every auth frame not carrying credential from
// now on.
func (s *authFrameServer) requireCredential(credential string) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.requiredCredential = credential
}

func newAuthFrameServer(t *testing.T) *authFrameServer {
	t.Helper()
	s := &authFrameServer{}
	s.srv = httptest.NewServer(http.HandlerFunc(s.serve))
	t.Cleanup(s.srv.Close)
	return s
}

func (s *authFrameServer) url() string {
	return "ws" + strings.TrimPrefix(s.srv.URL, "http")
}

// otherFrames are the text frames other than auth, in arrival order.
func (s *authFrameServer) otherFrames() []string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return append([]string(nil), s.others...)
}

func (s *authFrameServer) authData() []map[string]any {
	s.mu.Lock()
	defer s.mu.Unlock()
	return append([]map[string]any(nil), s.auth...)
}

// dropConnections cuts every open connection at the transport, as a network
// failure would.
func (s *authFrameServer) dropConnections() {
	s.mu.Lock()
	conns := s.conns
	s.conns = nil
	s.mu.Unlock()
	for _, conn := range conns {
		_ = conn.Close()
	}
}

// closeConnections sends a Close frame with code and reason on every open
// connection: the client sees the server close it.
func (s *authFrameServer) closeConnections(code uint16, reason string) {
	s.mu.Lock()
	conns := append([]net.Conn(nil), s.conns...)
	if s.closed == nil {
		s.closed = map[net.Conn]bool{}
	}
	for _, conn := range conns {
		s.closed[conn] = true
	}
	s.mu.Unlock()
	payload := binary.BigEndian.AppendUint16(nil, code)
	payload = append(payload, reason...)
	for _, conn := range conns {
		_ = writeFrame(conn, 0x8, payload)
	}
}

// sendToAll sends payload as a text frame on every open connection. Send it
// only once the client is authenticated, or core does not deliver it.
func (s *authFrameServer) sendToAll(payload string) {
	s.mu.Lock()
	conns := append([]net.Conn(nil), s.conns...)
	s.mu.Unlock()
	for _, conn := range conns {
		_ = writeFrame(conn, 0x1, []byte(payload))
	}
}

func (s *authFrameServer) serve(w http.ResponseWriter, r *http.Request) {
	sum := sha1.Sum([]byte(r.Header.Get("Sec-WebSocket-Key") + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"))
	conn, rw, err := w.(http.Hijacker).Hijack()
	if err != nil {
		return
	}
	defer conn.Close()
	defer writeLocks.Delete(conn)
	s.mu.Lock()
	s.conns = append(s.conns, conn)
	s.mu.Unlock()
	_, _ = rw.WriteString("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n" +
		"Sec-WebSocket-Accept: " + base64.StdEncoding.EncodeToString(sum[:]) + "\r\n\r\n")
	if rw.Flush() != nil {
		return
	}

	for {
		opcode, payload, err := readFrame(rw.Reader)
		if err != nil {
			return
		}
		switch opcode {
		case 0x8: // close
			s.mu.Lock()
			answered := s.closed[conn]
			s.mu.Unlock()
			if !answered {
				_ = writeFrame(conn, 0x8, payload)
			}
			return
		case 0x9: // ping
			_ = writeFrame(conn, 0xA, payload)
		case 0x1: // text
			var frame struct {
				Event string         `json:"event"`
				Data  map[string]any `json:"data"`
			}
			if json.Unmarshal(payload, &frame) != nil {
				continue
			}
			if frame.Event != "auth" {
				text, requestID := string(payload), ""
				if frame.Event == "subscribe" {
					text, requestID = takeRequestID(text)
				}
				s.mu.Lock()
				s.others = append(s.others, text)
				ack := s.ackSubscribes && frame.Event == "subscribe"
				refuse := s.refuseSubscribes && frame.Event == "subscribe"
				s.mu.Unlock()
				if refuse {
					_ = writeFrame(conn, 0x1, []byte(`{"event":"error","code":1001,"data":{"message":"Subscription limit exceeded"},"requestId":"`+requestID+`"}`))
				} else if ack {
					_ = writeFrame(conn, 0x1, subscribedAck(frame.Data))
				}
				continue
			}
			s.mu.Lock()
			s.auth = append(s.auth, frame.Data)
			required := s.requiredCredential
			s.mu.Unlock()
			if required != "" && frame.Data["apikey"] != required && frame.Data["token"] != required && frame.Data["sdkToken"] != required {
				_ = writeFrame(conn, 0x1, []byte(`{"event":"error","code":1000,"data":{"message":"Invalid token"}}`))
				continue
			}
			_ = writeFrame(conn, 0x1, []byte(`{"event":"authenticated","data":{"message":"Authenticated successfully"}}`))
		}
	}
}

// requestIDMember is the last member of a subscribe frame (#624).
var requestIDMember = regexp.MustCompile(`,"requestId":"(fm:\d+:\d+)"}$`)

// takeRequestID takes the requestId out of a subscribe frame, so that frames
// compare by what they ask for. A frame without a well-formed one is marked,
// and matches nothing.
func takeRequestID(frame string) (string, string) {
	match := requestIDMember.FindStringSubmatch(frame)
	if match == nil {
		return "no requestId: " + frame, ""
	}
	return strings.TrimSuffix(frame, match[0]) + "}", match[1]
}

func subscribedAck(data map[string]any) []byte {
	id := fmt.Sprintf("id-%v-%v", data["channel"], data["symbol"])
	if data["afterHours"] == true {
		id += "-ah"
	}
	ack := map[string]any{"id": id}
	for k, v := range data {
		ack[k] = v
	}
	out, _ := json.Marshal(map[string]any{"event": "subscribed", "data": ack})
	return out
}

func readFrame(r *bufio.Reader) (byte, []byte, error) {
	var head [2]byte
	if _, err := io.ReadFull(r, head[:]); err != nil {
		return 0, nil, err
	}
	length := uint64(head[1] & 0x7f)
	switch length {
	case 126:
		var ext [2]byte
		if _, err := io.ReadFull(r, ext[:]); err != nil {
			return 0, nil, err
		}
		length = uint64(binary.BigEndian.Uint16(ext[:]))
	case 127:
		var ext [8]byte
		if _, err := io.ReadFull(r, ext[:]); err != nil {
			return 0, nil, err
		}
		length = binary.BigEndian.Uint64(ext[:])
	}
	var mask [4]byte
	masked := head[1]&0x80 != 0
	if masked {
		if _, err := io.ReadFull(r, mask[:]); err != nil {
			return 0, nil, err
		}
	}
	payload := make([]byte, length)
	if _, err := io.ReadFull(r, payload); err != nil {
		return 0, nil, err
	}
	if masked {
		for i := range payload {
			payload[i] ^= mask[i%4]
		}
	}
	return head[0] & 0x0f, payload, nil
}

// writeLocks holds one mutex per connection, so one frame's bytes do not
// interleave with another's when the serve goroutine (pong, acks) and a test
// (sendToAll) write to the same connection, and a connection whose peer stops
// reading holds up no other.
var writeLocks sync.Map // net.Conn -> *sync.Mutex

func writeFrame(conn net.Conn, opcode byte, payload []byte) error {
	lock, _ := writeLocks.LoadOrStore(conn, &sync.Mutex{})
	mu := lock.(*sync.Mutex)
	mu.Lock()
	defer mu.Unlock()
	frame := []byte{0x80 | opcode}
	if len(payload) < 126 {
		frame = append(frame, byte(len(payload)))
	} else {
		frame = append(frame, 126, byte(len(payload)>>8), byte(len(payload)))
	}
	_, err := conn.Write(append(frame, payload...))
	return err
}
