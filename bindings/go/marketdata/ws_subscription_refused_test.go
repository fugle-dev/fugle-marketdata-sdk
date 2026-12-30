// ws_subscription_refused_test.go - a refused subscribe reaches Errors() as
// code 3007, and the server's 1001 still reaches Messages() (#624).
//
// Run: CGO_ENABLED=1 go test -run SubscriptionRefused -short .

package marketdata

import (
	"strings"
	"testing"
	"time"
)

func TestSubscriptionRefused_ReportsAndStillDeliversTheMessage(t *testing.T) {
	srv := newAuthFrameServer(t)
	srv.refuseSubscribes = true
	client, err := NewFugleWebSocketClient(WithApiKey("the-key"), WithBaseUrl(srv.url()))
	if err != nil {
		t.Fatalf("NewFugleWebSocketClient: %v", err)
	}
	defer client.Close()
	if err := client.Connect(); err != nil {
		t.Fatalf("Connect: %v", err)
	}
	if err := client.Subscribe("trades", "2330"); err != nil {
		t.Fatalf("Subscribe: %v", err)
	}

	timeout := time.After(10 * time.Second)
	var reported, delivered bool
	for !reported || !delivered {
		select {
		case err := <-client.Errors():
			info, ok := ErrorInfoOf(err)
			if !ok || info.Code != 3007 || !strings.Contains(info.Message, "trades:2330") {
				t.Fatalf("error = %v, want code 3007 naming trades:2330", err)
			}
			reported = true
		case message := <-client.Messages():
			if message.Event == "error" {
				if message.ErrorCode == nil || *message.ErrorCode != 1001 {
					t.Fatalf("message = %v, want the server's 1001", message.Raw)
				}
				delivered = true
			}
		case <-timeout:
			t.Fatalf("3007 reported: %v, 1001 delivered: %v", reported, delivered)
		}
	}
}
