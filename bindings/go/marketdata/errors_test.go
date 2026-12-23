package marketdata

import (
	"errors"
	"fmt"
	"testing"
)

func TestErrorInfoOf_MarketDataErrorVariant(t *testing.T) {
	info := ErrorInfo{Code: 2003, SourceKind: ErrorSourceKindClient, Message: "HTTP 404: not found"}
	err := NewMarketDataErrorApiError("HTTP 404: not found", info)

	got, ok := ErrorInfoOf(err)
	if !ok {
		t.Fatal("ErrorInfoOf did not recognise *MarketDataError")
	}
	if got.Code != 2003 || got.Message != "HTTP 404: not found" {
		t.Fatalf("got %+v, want code=2003", got)
	}
}

func TestErrorInfoOf_ClientClosedHasNoMsgField(t *testing.T) {
	info := ErrorInfo{Code: 2010, SourceKind: ErrorSourceKindClient, Message: "Client already closed"}
	err := NewMarketDataErrorClientClosed(info)

	got, ok := ErrorInfoOf(err)
	if !ok {
		t.Fatal("ErrorInfoOf did not recognise ClientClosed")
	}
	if got.Code != 2010 {
		t.Fatalf("got code=%d, want 2010", got.Code)
	}
}

func TestErrorInfoOf_UnrecognisedErrorReturnsFalse(t *testing.T) {
	if _, ok := ErrorInfoOf(nil); ok {
		t.Fatal("nil error should not carry an ErrorInfo")
	}

	if _, ok := ErrorInfoOf(&StreamError{}); !ok {
		t.Fatal("a zero StreamError is still a recognised type")
	}
	if _, ok := ErrorInfoOf(errUnrelated{}); ok {
		t.Fatal("unrelated error type should not carry an ErrorInfo")
	}
}

type errUnrelated struct{}

func (errUnrelated) Error() string { return "unrelated" }

// Every variant of MarketDataError: how to build one, its errors.Is sentinel,
// and whether errors.As finds the variant's own type.
var errorVariants = []struct {
	name     string
	new      func(msg string, info ErrorInfo) *MarketDataError
	sentinel error
	as       func(err error) bool
}{
	{"ConnectionError", NewMarketDataErrorConnectionError, ErrMarketDataErrorConnectionError, asVariant[*MarketDataErrorConnectionError]},
	{"AuthError", NewMarketDataErrorAuthError, ErrMarketDataErrorAuthError, asVariant[*MarketDataErrorAuthError]},
	{"RateLimitError", NewMarketDataErrorRateLimitError, ErrMarketDataErrorRateLimitError, asVariant[*MarketDataErrorRateLimitError]},
	{"InvalidSymbol", NewMarketDataErrorInvalidSymbol, ErrMarketDataErrorInvalidSymbol, asVariant[*MarketDataErrorInvalidSymbol]},
	{"ParseError", NewMarketDataErrorParseError, ErrMarketDataErrorParseError, asVariant[*MarketDataErrorParseError]},
	{"TimeoutError", NewMarketDataErrorTimeoutError, ErrMarketDataErrorTimeoutError, asVariant[*MarketDataErrorTimeoutError]},
	{"WebSocketError", NewMarketDataErrorWebSocketError, ErrMarketDataErrorWebSocketError, asVariant[*MarketDataErrorWebSocketError]},
	{"ClientClosed", func(_ string, info ErrorInfo) *MarketDataError { return NewMarketDataErrorClientClosed(info) },
		ErrMarketDataErrorClientClosed, asVariant[*MarketDataErrorClientClosed]},
	{"ConfigError", NewMarketDataErrorConfigError, ErrMarketDataErrorConfigError, asVariant[*MarketDataErrorConfigError]},
	{"ApiError", NewMarketDataErrorApiError, ErrMarketDataErrorApiError, asVariant[*MarketDataErrorApiError]},
	{"Other", NewMarketDataErrorOther, ErrMarketDataErrorOther, asVariant[*MarketDataErrorOther]},
}

func asVariant[T error](err error) bool {
	var target T
	return errors.As(err, &target)
}

// Error() of every variant is ErrorInfo.Message, not a dump of the fields (#492).
func TestErrorTextIsTheMessage(t *testing.T) {
	status, body := uint16(404), "the body"
	infos := map[string]ErrorInfo{
		"no status": {Code: 2001, Message: "the message"},
		"with status": {Code: 2003, Message: "the message", Status: &status, Body: &body,
			Headers: map[string]string{"x-test": "1"}},
	}
	for _, variant := range errorVariants {
		for name, info := range infos {
			t.Run(variant.name+"/"+name, func(t *testing.T) {
				var err error = variant.new("internal msg", info)
				assertText(t, err, "the message")
				// The variant itself, which errors.As hands out.
				assertText(t, errors.Unwrap(err), "the message")

				wrapped := fmt.Errorf("connect failed: %w", err)
				assertText(t, wrapped, "connect failed: the message")
				if !errors.Is(wrapped, variant.sentinel) || !variant.as(wrapped) {
					t.Errorf("errors.Is / errors.As no longer find %s", variant.name)
				}
				got, ok := ErrorInfoOf(wrapped)
				if !ok || got.Code != info.Code || got.Status != info.Status || got.Body != info.Body {
					t.Errorf("ErrorInfoOf = %+v, %v, want %+v", got, ok, info)
				}
			})
		}
	}
}

// Without a message there is still a text.
func TestErrorTextWithoutAMessage(t *testing.T) {
	for _, variant := range errorVariants {
		t.Run(variant.name, func(t *testing.T) {
			want := "internal msg"
			if variant.name == "ClientClosed" {
				want = "ClientClosed" // has no Msg
			}
			assertText(t, variant.new("internal msg", ErrorInfo{}), want)
			assertText(t, variant.new("", ErrorInfo{}), variant.name)
		})
	}
	assertText(t, &MarketDataError{}, "MarketDataError")
	assertText(t, &StreamError{}, "StreamError")
}

func assertText(t *testing.T, err error, want string) {
	t.Helper()
	for verb, got := range map[string]string{
		"%v": fmt.Sprintf("%v", err), "%+v": fmt.Sprintf("%+v", err), "%s": fmt.Sprintf("%s", err),
	} {
		if got != want {
			t.Errorf("%s = %q, want %q", verb, got, want)
		}
	}
	// Last: a nil inside would panic here, which fmt recovers from above.
	if !t.Failed() && err.Error() != want {
		t.Errorf("Error() = %q, want %q", err.Error(), want)
	}
}
