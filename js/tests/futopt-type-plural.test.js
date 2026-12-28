/**
 * The positional `type` of the futopt lists takes the plurals the Python
 * package has always taken, and sends the API's own value (#565). Asserted
 * against the request a loopback server receives.
 */
const http = require('http');
const { RestClient } = require('../');

const urls = [];
let server;
let intraday;

beforeAll(async () => {
  server = http.createServer((req, res) => {
    urls.push(req.url);
    res.writeHead(200, { 'Content-Type': 'application/json' });
    res.end('{}');
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const baseUrl = `http://127.0.0.1:${server.address().port}`;
  intraday = new RestClient({ apiKey: 'test-key', baseUrl }).futopt.intraday;
});

afterAll(async () => {
  // The Rust client pools keep-alive connections; close them or jest hangs.
  server.closeAllConnections();
  await new Promise((resolve) => server.close(resolve));
});

it.each([
  ['FUTURES', 'FUTURE'],
  ['futures', 'FUTURE'],
  ['OPTIONS', 'OPTION'],
  ['Options', 'OPTION'],
])('%s is sent as %s', async (given, sent) => {
  urls.length = 0;
  await intraday.products(given);
  await intraday.tickers(given);
  expect(urls).toEqual([
    `/v1.0/futopt/intraday/products?type=${sent}`,
    `/v1.0/futopt/intraday/tickers?type=${sent}`,
  ]);
});
