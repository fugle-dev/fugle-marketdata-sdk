"""Real-API smoke test for the published `fugle-marketdata` package.

Run by .github/workflows/smoke-real-api.yml against the public Fugle MarketData
API (https://developer.fugle.tw/docs/data/intro). Reads the key from the
FUGLE_API_KEY environment variable and never prints it, nor any response body
or error message: the last stdout line is a JSON summary of pass/fail flags,
field presence and counts, prefixed with SMOKE_RESULT.

REST: stock intraday ticker and quote for 2330. Both answer at any hour; the
quote's closePrice is only there once the stock has traded, so it is reported
but not required.

WebSocket: connect and authenticate, subscribe to 2330 aggregates, then wait a
little for the first snapshot/data frame. Outside trading hours the server may
send none, so "subscribed" is the pass line and data is reported on top.
"""

import json
import os
import sys
import threading
import time
from importlib.metadata import version

from fugle_marketdata import ReconnectConfig, RestClient, WebSocketClient

SYMBOL = "2330"
CHANNEL = "aggregates"
SUBSCRIBE_TIMEOUT_S = 10
DATA_TIMEOUT_S = 20


def describe(exc):
    """Error class and numeric codes only: messages may echo response text."""
    parts = [type(exc).__name__]
    for attr in ("code", "status"):
        value = getattr(exc, attr, None)
        if value is not None:
            parts.append(f"{attr}={value}")
    return " ".join(parts)


def rest(key):
    r = {"rest_ok": False, "ticker_ok": False, "ticker_name": False,
         "quote_ok": False, "quote_close": False, "rest_error": None}
    try:
        intraday = RestClient(api_key=key).stock.intraday
        ticker = intraday.ticker(SYMBOL)
        r["ticker_ok"] = ticker.get("symbol") == SYMBOL
        r["ticker_name"] = bool(ticker.get("name"))
        quote = intraday.quote(SYMBOL)
        r["quote_ok"] = quote.get("symbol") == SYMBOL
        r["quote_close"] = quote.get("closePrice") is not None
    except Exception as exc:  # noqa: BLE001 - reported, not raised
        r["rest_error"] = describe(exc)
    r["rest_ok"] = r["ticker_ok"] and r["ticker_name"] and r["quote_ok"]
    return r


def ws(key):
    r = {"ws_ok": False, "ws_auth": False, "ws_subscribed": False,
         "ws_data": False, "ws_first_event": None, "ws_data_ms": None, "ws_error": None}
    subscribed = threading.Event()
    got_data = threading.Event()
    server_error = []
    state = {}

    def on_message(msg):
        event = msg.get("event")
        if event == "subscribed":
            subscribed.set()
        elif event in ("snapshot", "data") and not got_data.is_set():
            state["first_event"] = event
            state["data_at"] = time.monotonic()
            got_data.set()
        elif event == "error":
            server_error.append(f"server error code={msg.get('code')}")
            subscribed.set()  # wake the waiter; the error is reported

    stock = None
    try:
        client = WebSocketClient(api_key=key, reconnect=ReconnectConfig.disabled(),
                                 auth_timeout_ms=15000)
        stock = client.stock
        stock.on("message", on_message)
        stock.connect()  # returns once authenticated, raises AuthError if rejected
        r["ws_auth"] = True
        stock.subscribe(CHANNEL, SYMBOL)
        subscribed.wait(SUBSCRIBE_TIMEOUT_S)
        if server_error:
            r["ws_error"] = server_error[0]
        elif not subscribed.is_set():
            r["ws_error"] = f"no subscribed frame within {SUBSCRIBE_TIMEOUT_S}s"
        else:
            r["ws_subscribed"] = True
            started = time.monotonic()
            if got_data.wait(DATA_TIMEOUT_S):
                r["ws_data"] = True
                r["ws_first_event"] = state["first_event"]
                r["ws_data_ms"] = max(0, int((state["data_at"] - started) * 1000))
    except Exception as exc:  # noqa: BLE001 - reported, not raised
        r["ws_error"] = describe(exc)
    finally:
        if stock is not None:
            try:
                stock.disconnect()
            except Exception:  # noqa: BLE001 - already closed
                pass
    r["ws_ok"] = r["ws_auth"] and r["ws_subscribed"]
    return r


def main():
    key = os.environ.get("FUGLE_API_KEY", "")
    if not key.strip():
        print("FUGLE_API_KEY is not set", file=sys.stderr)
        return 2
    result = {"lang": "python", "version": version("fugle-marketdata")}
    result.update(rest(key))
    result.update(ws(key))
    print("SMOKE_RESULT " + json.dumps(result, separators=(",", ":")))
    return 0 if result["rest_ok"] and result["ws_ok"] else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as exc:  # noqa: BLE001 - no traceback: it may quote a response
        print(f"smoke crashed: {describe(exc)}", file=sys.stderr)
        sys.exit(1)
