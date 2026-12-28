/**
 * What every REST method puts on the wire in its positional form, byte for
 * byte (#565).
 *
 * Recorded from the implementation that chained core's typed builders, before
 * the methods moved to core's parameter table, so that the move cannot change
 * a path, a query string, the order of its keys, or which error comes first.
 */
const http = require('http');
const { RestClient } = require('../');

let client;
let server;
const urls = [];

beforeAll(async () => {
  server = http.createServer((req, res) => {
    urls.push(req.url);
    res.writeHead(200, { 'Content-Type': 'application/json' });
    res.end('{}');
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  client = new RestClient({ apiKey: 'test-key', baseUrl: `http://127.0.0.1:${server.address().port}` });
});

afterAll(async () => {
  // The Rust client pools keep-alive connections; close them or jest hangs.
  server.closeAllConnections();
  await new Promise((resolve) => server.close(resolve));
});

beforeEach(() => {
  urls.length = 0;
});

const call = (name, args) => {
  const path = name.split('.');
  const method = path.pop();
  const target = path.reduce((obj, key) => obj[key], client);
  return target[method](...args);
};

const FROM = '2026-01-01';
const TO = '2026-01-02';
const RANGE = `from=${FROM}&to=${TO}&timeframe=D`;

// [method, positional arguments, request target after /v1.0]
const CASES = [
  ['stock.intraday.quote', ['2330'], '/stock/intraday/quote/2330'],
  ['stock.intraday.quote', ['2330', true], '/stock/intraday/quote/2330?type=oddlot'],
  ['stock.intraday.quote', ['2330', false], '/stock/intraday/quote/2330'],
  ['stock.intraday.quote', [''], '/stock/intraday/quote/'],
  ['stock.intraday.quote', ['台 積/電'], '/stock/intraday/quote/%E5%8F%B0%20%E7%A9%8D%2F%E9%9B%BB'],
  ['stock.intraday.ticker', ['2330'], '/stock/intraday/ticker/2330'],
  ['stock.intraday.candles', ['2330'], '/stock/intraday/candles/2330'],
  ['stock.intraday.candles', ['2330', '5'], '/stock/intraday/candles/2330?timeframe=5'],
  ['stock.intraday.candles', ['2330', ''], '/stock/intraday/candles/2330?timeframe='],
  ['stock.intraday.trades', ['2330'], '/stock/intraday/trades/2330'],
  ['stock.intraday.volumes', ['2330'], '/stock/intraday/volumes/2330'],
  ['stock.intraday.tickers', ['EQUITY'], '/stock/intraday/tickers?type=EQUITY'],
  ['stock.intraday.tickers', ['EQUITY', 'TWSE', 'TSE', '24&x=1', true],
    '/stock/intraday/tickers?type=EQUITY&exchange=TWSE&market=TSE&industry=24%26x%3D1&isNormal=true'],
  ['stock.intraday.tickers', ['EQUITY', null, undefined, null, false],
    '/stock/intraday/tickers?type=EQUITY&isNormal=false'],
  ['stock.historical.candles', ['2330'], '/stock/historical/candles/2330'],
  ['stock.historical.candles', ['2330', FROM, TO, 'D'], `/stock/historical/candles/2330?${RANGE}`],
  ['stock.historical.stats', ['2330'], '/stock/historical/stats/2330'],
  ['stock.snapshot.quotes', ['TSE'], '/stock/snapshot/quotes/TSE'],
  ['stock.snapshot.quotes', ['TSE', 'COMMONSTOCK'], '/stock/snapshot/quotes/TSE?type=COMMONSTOCK'],
  ['stock.snapshot.movers', ['TSE'], '/stock/snapshot/movers/TSE'],
  ['stock.snapshot.movers', ['TSE', 'up', 'percent'], '/stock/snapshot/movers/TSE?direction=up&change=percent'],
  ['stock.snapshot.actives', ['TSE'], '/stock/snapshot/actives/TSE'],
  ['stock.snapshot.actives', ['TSE', 'volume'], '/stock/snapshot/actives/TSE?trade=volume'],
  ['stock.technical.sma', ['2330'], '/stock/technical/sma/2330'],
  ['stock.technical.sma', ['2330', FROM, TO, 'D', 20], `/stock/technical/sma/2330?${RANGE}&period=20`],
  ['stock.technical.rsi', ['2330'], '/stock/technical/rsi/2330'],
  ['stock.technical.rsi', ['2330', FROM, TO, 'D', 14], `/stock/technical/rsi/2330?${RANGE}&period=14`],
  ['stock.technical.kdj', ['2330'], '/stock/technical/kdj/2330'],
  ['stock.technical.kdj', ['2330', FROM, TO, 'D', 9, 3, 4],
    `/stock/technical/kdj/2330?${RANGE}&rPeriod=9&kPeriod=3&dPeriod=4`],
  ['stock.technical.macd', ['2330'], '/stock/technical/macd/2330'],
  ['stock.technical.macd', ['2330', FROM, TO, 'D', 12, 26, 9],
    `/stock/technical/macd/2330?${RANGE}&fast=12&slow=26&signal=9`],
  ['stock.technical.bb', ['2330'], '/stock/technical/bb/2330'],
  ['stock.technical.bb', ['2330', FROM, TO, 'D', 20], `/stock/technical/bb/2330?${RANGE}&period=20`],
  ...[
    ['capitalChanges', 'capital-changes'],
    ['dividends', 'dividends'],
    ['listingApplicants', 'listing-applicants'],
  ].flatMap(([name, segment]) => [
    [`stock.corporateActions.${name}`, [], `/stock/corporate-actions/${segment}`],
    [`stock.corporateActions.${name}`, [FROM], `/stock/corporate-actions/${segment}?start_date=${FROM}`],
    [`stock.corporateActions.${name}`, [FROM, TO],
      `/stock/corporate-actions/${segment}?start_date=${FROM}&end_date=${TO}`],
  ]),
  ['futopt.intraday.quote', ['TXFA6/TXFB6'], '/futopt/intraday/quote/TXFA6%2FTXFB6'],
  ['futopt.intraday.ticker', ['TXFA6'], '/futopt/intraday/ticker/TXFA6'],
  ['futopt.intraday.candles', ['TXFA6'], '/futopt/intraday/candles/TXFA6'],
  ['futopt.intraday.candles', ['TXFA6', '5'], '/futopt/intraday/candles/TXFA6?timeframe=5'],
  ['futopt.intraday.trades', ['TXFA6'], '/futopt/intraday/trades/TXFA6'],
  ['futopt.intraday.volumes', ['TXFA6'], '/futopt/intraday/volumes/TXFA6'],
  ['futopt.intraday.tickers', ['FUTURE'], '/futopt/intraday/tickers?type=FUTURE'],
  ['futopt.intraday.tickers', ['option', 'TAIFEX', true, 'etf', false],
    '/futopt/intraday/tickers?type=OPTION&exchange=TAIFEX&session=AFTERHOURS&contractType=E&isSpread=false'],
  ['futopt.intraday.tickers', ['FUTURE', null, false], '/futopt/intraday/tickers?type=FUTURE'],
  ['futopt.intraday.products', ['Option'], '/futopt/intraday/products?type=OPTION'],
  ['futopt.intraday.products', ['FUTURE', 'i'], '/futopt/intraday/products?type=FUTURE&contractType=I'],
  ['futopt.historical.candles', ['TXF'], '/futopt/historical/candles/TXF'],
  ['futopt.historical.candles', ['TXF', FROM, TO, 'D', true, '1!', 'open,close', 'asc'],
    `/futopt/historical/candles/TXF?from=${FROM}&to=${TO}&contractMonth=1%21&fields=open%2Cclose`
      + '&timeframe=D&sort=asc&session=afterhours'],
  ['futopt.historical.candles', ['TXF', null, null, null, false], '/futopt/historical/candles/TXF'],
  ['futopt.historical.daily', ['TXF'], '/futopt/historical/daily/TXF'],
  ['futopt.historical.daily', ['TXF', TO, true, '202601'],
    `/futopt/historical/daily/TXF?date=${TO}&contractMonth=202601&session=afterhours`],
];

it('covers every endpoint with a positional form', () => {
  // stock.ownership.* take the params object only.
  expect(new Set(CASES.map(([name]) => name)).size).toBe(28);
});

it.each(CASES)('%s(...%j)', async (name, args, target) => {
  await expect(call(name, args)).resolves.toEqual({});
  expect(urls).toEqual([`/v1.0${target}`]);
});

it.each(
  [
    ['I', 'I', 'index'],
    ['R', 'r', 'RATE'],
    ['B', 'B', 'bond'],
    ['C', 'c', 'Currency'],
    ['S', 'S', 'STOCK'],
    ['E', 'e', 'ETF'],
  ].flatMap(([sent, ...spellings]) => spellings.map((spelling) => [spelling, sent])),
)('contractType %s is sent as %s', async (spelling, sent) => {
  await call('futopt.intraday.products', ['FUTURE', spelling]);
  await call('futopt.intraday.tickers', ['FUTURE', null, null, spelling]);
  expect(urls).toEqual([
    `/v1.0/futopt/intraday/products?type=FUTURE&contractType=${sent}`,
    `/v1.0/futopt/intraday/tickers?type=FUTURE&contractType=${sent}`,
  ]);
});

const TYPE_ERROR = undefined;

// [method, arguments, code, message]: of two wrong arguments, the first one
// checked is the one reported.
it.each([
  ['stock.technical.sma', ['2330', 1, 2, 3, 'x'], TYPE_ERROR, '`stock.technical.sma`: from must be a string'],
  ['stock.technical.sma', [undefined, null, null, null, 1.5], TYPE_ERROR, '`stock.technical.sma`: period must be'],
  ['stock.technical.sma', [undefined, FROM], TYPE_ERROR, '`stock.technical.sma`: symbol is required'],
  ['futopt.historical.candles', ['TXF', null, null, null, 1, 2], TYPE_ERROR,
    '`futopt.historical.candles`: afterHours must be a boolean'],
  ['futopt.intraday.tickers', ['BOND', null, 1, 'z'], TYPE_ERROR,
    '`futopt.intraday.tickers`: afterHours must be a boolean'],
  ['futopt.intraday.tickers', ['bond', null, null, 'z'], 1005, "Invalid type 'bond': must be 'FUTURE' or 'OPTION'"],
  ['futopt.intraday.tickers', ['FUTURE', null, null, 'z'], 1005, "Invalid contractType 'z': must be I/R/B/C/S/E"],
  ['futopt.intraday.products', ['bond', 'z'], 1005, "Invalid type 'bond': must be 'FUTURE' or 'OPTION'"],
  ['futopt.intraday.products', ['', 'z'], 1005, "Invalid type '': must be 'FUTURE' or 'OPTION'"],
  // The abbreviations are for the UniFFI bindings only.
  ['futopt.intraday.products', ['F'], 1005, "Invalid type 'F': must be 'FUTURE' or 'OPTION'"],
  ['futopt.intraday.tickers', ['O'], 1005, "Invalid type 'O': must be 'FUTURE' or 'OPTION'"],
  ['futopt.intraday.products', ['FUTURE', ''], 1005, "Invalid contractType '': must be I/R/B/C/S/E"],
])('%s(...%j) is refused before it is sent', async (name, args, code, message) => {
  const err = await call(name, args).then(
    () => {
      throw new Error('expected a rejection');
    },
    (e) => e,
  );
  expect(err.message.startsWith(message)).toBe(true);
  expect(err.code).toBe(code);
  // By name: jest runs tests in a realm with a `TypeError` of its own.
  expect(err.name).toBe(code === TYPE_ERROR ? 'TypeError' : 'Error');
  expect(urls).toEqual([]);
});

it('sends the params object of the futopt lists without checking its values', async () => {
  await call('futopt.intraday.products', [{ type: 'bond', contractType: 'z' }]);
  await call('futopt.intraday.tickers', [{ contractType: 'index', type: 'futures' }]);
  expect(urls).toHaveLength(2);
  expect(urls.map((url) => Object.fromEntries(new URL(url, 'http://localhost').searchParams))).toEqual([
    { type: 'bond', contractType: 'z' },
    { type: 'futures', contractType: 'index' },
  ]);
});
