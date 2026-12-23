'use strict';
// Real-API smoke test for the published `@fugle/marketdata` package.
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

const { RestClient, WebSocketClient } = require('@fugle/marketdata');
const { version } = require('@fugle/marketdata/package.json');

const SYMBOL = '2330';
const CHANNEL = 'aggregates';
const SUBSCRIBE_TIMEOUT_MS = 10_000;
const DATA_TIMEOUT_MS = 20_000;

// Error class and numeric codes only: messages may echo response text.
function describe(err) {
  if (err instanceof Error) {
    const parts = [err.name || 'Error'];
    if (err.code !== undefined) parts.push(`code=${err.code}`);
    if (err.status !== undefined) parts.push(`status=${err.status}`);
    return parts.join(' ');
  }
  // Published versions before #445: connect() rejects with the server's data
  // object, not an Error, when credentials are refused.
  const code = err && typeof err === 'object' && err.code !== undefined ? ` code=${err.code}` : '';
  return `auth rejected${code}`;
}

async function rest(key) {
  const r = { rest_ok: false, ticker_ok: false, ticker_name: false,
    quote_ok: false, quote_close: false, rest_error: null };
  try {
    const intraday = new RestClient({ apiKey: key }).stock.intraday;
    const ticker = await intraday.ticker({ symbol: SYMBOL });
    r.ticker_ok = ticker.symbol === SYMBOL;
    r.ticker_name = Boolean(ticker.name);
    const quote = await intraday.quote({ symbol: SYMBOL });
    r.quote_ok = quote.symbol === SYMBOL;
    r.quote_close = quote.closePrice !== undefined && quote.closePrice !== null;
  } catch (err) {
    r.rest_error = describe(err);
  }
  r.rest_ok = r.ticker_ok && r.ticker_name && r.quote_ok;
  return r;
}

function waitFor(predicate, timeoutMs) {
  return new Promise((resolve) => {
    const started = Date.now();
    const timer = setInterval(() => {
      if (predicate() || Date.now() - started >= timeoutMs) {
        clearInterval(timer);
        resolve(predicate());
      }
    }, 50);
  });
}

async function ws(key) {
  const r = { ws_ok: false, ws_auth: false, ws_subscribed: false,
    ws_data: false, ws_first_event: null, ws_data_ms: null, ws_error: null };
  const seen = { subscribed: false, serverError: null, firstEvent: null, dataAt: null };
  const client = new WebSocketClient({ apiKey: key, reconnect: { enabled: false }, authTimeoutMs: 15_000 });
  const stock = client.stock;
  stock.on('message', (raw) => {
    const msg = JSON.parse(raw);
    if (msg.event === 'subscribed') {
      seen.subscribed = true;
    } else if ((msg.event === 'snapshot' || msg.event === 'data') && seen.firstEvent === null) {
      seen.firstEvent = msg.event;
      seen.dataAt = Date.now();
    } else if (msg.event === 'error' && seen.serverError === null) {
      seen.serverError = `server error code=${msg.code}`;
    }
  });
  // Without an `error` listener the SDK ignores errors; keep the first one.
  let clientError = null;
  stock.on('error', (err) => { if (clientError === null) clientError = describe(err); });
  try {
    await stock.connect(); // resolves once authenticated
    r.ws_auth = true;
    stock.subscribe({ channel: CHANNEL, symbol: SYMBOL });
    await waitFor(() => seen.subscribed || seen.serverError !== null, SUBSCRIBE_TIMEOUT_MS);
    if (seen.serverError !== null) {
      r.ws_error = seen.serverError;
    } else if (!seen.subscribed) {
      r.ws_error = clientError || `no subscribed frame within ${SUBSCRIBE_TIMEOUT_MS / 1000}s`;
    } else {
      r.ws_subscribed = true;
      const started = Date.now();
      if (await waitFor(() => seen.firstEvent !== null, DATA_TIMEOUT_MS)) {
        r.ws_data = true;
        r.ws_first_event = seen.firstEvent;
        r.ws_data_ms = Math.max(0, seen.dataAt - started);
      }
    }
  } catch (err) {
    r.ws_error = describe(err);
  } finally {
    try { await stock.disconnect(); } catch { /* already closed */ }
  }
  r.ws_ok = r.ws_auth && r.ws_subscribed;
  return r;
}

async function main() {
  const key = process.env.FUGLE_API_KEY || '';
  if (!key.trim()) {
    console.error('FUGLE_API_KEY is not set');
    return 2;
  }
  const result = { lang: 'node', version, ...(await rest(key)), ...(await ws(key)) };
  console.log(`SMOKE_RESULT ${JSON.stringify(result)}`);
  return result.rest_ok && result.ws_ok ? 0 : 1;
}

main().then((code) => process.exit(code), (err) => {
  console.error(`smoke crashed: ${describe(err)}`);
  process.exit(1);
});
