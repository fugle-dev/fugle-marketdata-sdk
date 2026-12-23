// Real-API smoke test for the published github.com/fugle-dev/fugle-marketdata-go/v3
// module.
//
// Run by .github/workflows/smoke-real-api.yml against the public Fugle
// MarketData API (https://developer.fugle.tw/docs/data/intro). Reads the key
// from FUGLE_API_KEY and never prints it, nor any response body or error
// message: the last stdout line is a JSON summary of pass/fail flags, field
// presence and counts, prefixed with SMOKE_RESULT.
//
// REST: stock intraday ticker and quote for 2330; the quote's closePrice is
// only there once the stock has traded, so it is reported, not required.
// WebSocket: connect and authenticate, subscribe to 2330 aggregates, then wait
// a little for the first snapshot/data frame. Outside trading hours the server
// may send none, so "subscribed" is the pass line and data is reported on top.
// A data frame that does arrive must carry the subscribed symbol (#437).
package main

import (
	"encoding/json"
	"fmt"
	"os"
	"runtime/debug"
	"strings"
	"time"

	marketdata "github.com/fugle-dev/fugle-marketdata-go/v3"
)

const (
	symbol           = "2330"
	channel          = "aggregates"
	subscribeTimeout = 10 * time.Second
	dataTimeout      = 20 * time.Second
	modulePath       = "github.com/fugle-dev/fugle-marketdata-go/v3"
)

// describe reports the error kind and numeric codes only: messages may echo
// response text.
func describe(err error) string {
	if info, ok := marketdata.ErrorInfoOf(err); ok {
		s := fmt.Sprintf("MarketDataError code=%d", info.Code)
		if info.Status != nil {
			s += fmt.Sprintf(" status=%d", *info.Status)
		}
		return s
	}
	return fmt.Sprintf("%T", err)
}

func rest(key string, r map[string]any) {
	r["rest_ok"], r["ticker_ok"], r["ticker_name"] = false, false, false
	r["quote_ok"], r["quote_close"], r["rest_error"] = false, false, nil
	defer func() {
		r["rest_ok"] = r["ticker_ok"] == true && r["ticker_name"] == true && r["quote_ok"] == true
	}()

	client, err := marketdata.NewFugleRestClient(marketdata.WithApiKey(key))
	if err != nil {
		r["rest_error"] = describe(err)
		return
	}
	defer client.Destroy()
	intraday := client.Stock().Intraday()

	var ticker struct {
		Symbol string `json:"symbol"`
		Name   string `json:"name"`
	}
	body, err := intraday.GetTicker(symbol, nil)
	if err == nil {
		err = json.Unmarshal([]byte(body), &ticker)
	}
	if err != nil {
		r["rest_error"] = describe(err)
		return
	}
	r["ticker_ok"] = ticker.Symbol == symbol
	r["ticker_name"] = ticker.Name != ""

	var quote struct {
		Symbol     string   `json:"symbol"`
		ClosePrice *float64 `json:"closePrice"`
	}
	body, err = intraday.GetQuote(symbol, nil)
	if err == nil {
		err = json.Unmarshal([]byte(body), &quote)
	}
	if err != nil {
		r["rest_error"] = describe(err)
		return
	}
	r["quote_ok"] = quote.Symbol == symbol
	r["quote_close"] = quote.ClosePrice != nil
}

func ws(key string, r map[string]any) {
	r["ws_ok"], r["ws_auth"], r["ws_subscribed"], r["ws_data"] = false, false, false, false
	r["ws_first_event"], r["ws_data_ms"], r["ws_error"] = nil, nil, nil
	r["ws_symbol"] = nil // stays null without data
	defer func() {
		r["ws_ok"] = r["ws_auth"] == true && r["ws_subscribed"] == true && r["ws_symbol"] != false
	}()

	client, err := marketdata.NewFugleWebSocketClient(
		marketdata.WithApiKey(key),
		marketdata.WithoutReconnect(),
		marketdata.WithAuthTimeout(15*time.Second),
	)
	if err != nil {
		r["ws_error"] = describe(err)
		return
	}
	defer client.Close()

	if err := client.Connect(); err != nil { // returns once authenticated
		r["ws_error"] = describe(err)
		return
	}
	r["ws_auth"] = true
	if err := client.Subscribe(channel, symbol); err != nil {
		r["ws_error"] = describe(err)
		return
	}

	var clientErr string
	deadline := time.After(subscribeTimeout)
	var dataDeadline <-chan time.Time
	var started time.Time
	for {
		select {
		case msg, ok := <-client.Messages():
			if !ok {
				if r["ws_error"] == nil && r["ws_subscribed"] != true {
					r["ws_error"] = "message channel closed"
				}
				return
			}
			switch msg.Event {
			case "subscribed":
				if r["ws_subscribed"] != true {
					r["ws_subscribed"] = true
					started = time.Now()
					dataDeadline = time.After(dataTimeout)
					deadline = nil
				}
			case "snapshot", "data":
				if r["ws_subscribed"] == true {
					r["ws_data"] = true
					r["ws_first_event"] = msg.Event
					r["ws_data_ms"] = time.Since(started).Milliseconds()
					r["ws_symbol"] = msg.Symbol != nil && *msg.Symbol == symbol
					if r["ws_symbol"] != true {
						r["ws_error"] = "data frame without the subscribed symbol"
					}
					return
				}
			case "error":
				// After the subscription is confirmed a server error does not
				// undo it: ignored, as the other three languages do.
				if r["ws_subscribed"] == true {
					continue
				}
				code := "?"
				if msg.ErrorCode != nil {
					code = fmt.Sprint(*msg.ErrorCode)
				}
				r["ws_error"] = "server error code=" + code
				return
			}
		case err := <-client.Errors():
			if clientErr == "" && err != nil {
				clientErr = describe(err)
			}
		case <-deadline:
			if clientErr != "" {
				r["ws_error"] = clientErr
			} else {
				r["ws_error"] = fmt.Sprintf("no subscribed frame within %s", subscribeTimeout)
			}
			return
		case <-dataDeadline:
			return // subscribed, no data in time: still a pass
		}
	}
}

func moduleVersion() string {
	if info, ok := debug.ReadBuildInfo(); ok {
		for _, dep := range info.Deps {
			if dep.Path == modulePath {
				return dep.Version
			}
		}
	}
	return ""
}

func main() {
	key := os.Getenv("FUGLE_API_KEY")
	if strings.TrimSpace(key) == "" {
		fmt.Fprintln(os.Stderr, "FUGLE_API_KEY is not set")
		os.Exit(2)
	}
	r := map[string]any{"lang": "go", "version": moduleVersion()}
	rest(key, r)
	ws(key, r)
	out, _ := json.Marshal(r)
	fmt.Println("SMOKE_RESULT " + string(out))
	if r["rest_ok"] != true || r["ws_ok"] != true {
		os.Exit(1)
	}
}
