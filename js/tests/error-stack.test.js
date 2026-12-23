/**
 * Rejected REST calls and connect() say in `stack` where they were called
 * (#491). The native code builds the error on a later turn of the event loop,
 * where there is no JavaScript left to record.
 */
const http = require('http');
const { RestClient, WebSocketClient } = require('../');

const FIELDS = ['code', 'sourceKind', 'status', 'body', 'requestId', 'headers'];

let server;
let base;
let status = 404;

beforeAll(async () => {
  server = http.createServer((request, response) => {
    response.statusCode = status;
    response.end('{"message":"text"}');
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  base = `127.0.0.1:${server.address().port}/marketdata`;
});

afterAll(() => new Promise((resolve) => server.close(resolve)));

beforeEach(() => {
  status = 404;
});

const rest = () => new RestClient({ apiKey: 'k', baseUrl: `http://${base}` });
const websocket = () => new WebSocketClient({ apiKey: 'k', baseUrl: `ws://${base}` });

function expectCallSite(error, caller) {
  expect(Object.prototype.toString.call(error)).toBe('[object Error]');
  const [first, ...frames] = error.stack.split('\n    at ');
  expect(first).toBe(`${error.name}: ${error.message}`);
  expect(frames.join('\n')).toContain(caller);
  expect(frames.join('\n')).toContain('error-stack.test.js');
  // Not the SDK's own code.
  expect(error.stack).not.toContain('main.js');
}

test.each([
  ['stock.intraday', (c) => c.stock.intraday.quote('2330')],
  ['stock.historical', (c) => c.stock.historical.stats('2330')],
  ['stock.snapshot', (c) => c.stock.snapshot.quotes('TSE')],
  ['stock.technical', (c) => c.stock.technical.sma({ symbol: '2330', period: 5 })],
  ['stock.corporateActions', (c) => c.stock.corporateActions.dividends({})],
  ['stock.ownership', (c) => c.stock.ownership.etfHoldings({ symbol: '0050' })],
  ['futopt.intraday', (c) => c.futopt.intraday.products('FUTURE')],
  ['futopt.historical', (c) => c.futopt.historical.daily('TXF')],
])('a rejected %s call has its caller in the stack', async (_name, call) => {
  const client = rest();
  async function restCaller() {
    return await call(client);
  }
  const error = await restCaller().catch((e) => e);
  expectCallSite(error, 'restCaller');
  expect(error.code).toBe(2003);
  expect(error.status).toBe(404);
  // `stack` stays out of Object.keys() and JSON.
  expect(Object.keys(error)).toEqual(FIELDS);
});

test('every REST method is covered', () => {
  // main.js lists the classes by name: a new one has to be added there.
  const exported = require('../');
  const parents = ['RestClient', 'StockClient', 'FutOptClient', 'WebSocketClient'];
  const rests = Object.keys(exported).filter(
    (name) => name.endsWith('Client') && !name.endsWith('WebSocketClient') && !parents.includes(name),
  );
  expect(rests).toHaveLength(8);
  for (const name of rests) {
    const { prototype } = exported[name];
    for (const [method, { value }] of Object.entries(Object.getOwnPropertyDescriptors(prototype))) {
      if (method === 'constructor' || typeof value !== 'function') continue;
      expect([name, method, value[Symbol.for('@fugle/marketdata.asyncStack')]]).toEqual([name, method, true]);
    }
  }
});

test('a refused argument has its caller in the stack', async () => {
  const client = rest();
  async function argumentCaller() {
    return await client.stock.intraday.trades({ symbol: '2330', istrial: true });
  }
  const error = await argumentCaller().catch((e) => e);
  expectCallSite(error, 'argumentCaller');
  expect(error.code).toBe(1005);
});

test('a TypeError stays one', async () => {
  const client = rest();
  async function typeCaller() {
    return await client.stock.intraday.quote();
  }
  const error = await typeCaller().catch((e) => e);
  expect(error.name).toBe('TypeError');
  expectCallSite(error, 'typeCaller');
});

test('a rejected connect() has its caller in the stack', async () => {
  const { stock, futopt } = websocket();
  for (const client of [stock, futopt]) {
    client.on('error', () => {});
    const connectCaller = async () => await client.connect();
    const error = await connectCaller().catch((e) => e);
    expectCallSite(error, 'connectCaller');
    expect(error.code).toBe(3002);
    expect(Object.keys(error)).toEqual(FIELDS);
  }
});

test('a rejected connect() without await has its caller too', async () => {
  const { stock } = websocket();
  stock.on('error', () => {});
  function plainCaller() {
    return stock.connect();
  }
  const error = await new Promise((resolve) => plainCaller().then(undefined, resolve));
  expectCallSite(error, 'plainCaller');
});

test('a rejected measureLatency() has its caller in the stack', async () => {
  const { stock } = websocket();
  async function latencyCaller() {
    return await stock.measureLatency();
  }
  const error = await latencyCaller().catch((e) => e);
  expectCallSite(error, 'latencyCaller');
  expect(error.code).toBe(2010);
});

test('a call that succeeds resolves with the response, as a plain Promise', async () => {
  status = 200;
  const pending = rest().stock.intraday.quote('2330');
  expect(Object.prototype.toString.call(pending)).toBe('[object Promise]');
  expect(await pending).toEqual({ message: 'text' });
});

test('a method called on something else still throws at once', () => {
  const { quote } = rest().stock.intraday;
  expect(() => quote.call({}, '2330')).toThrow();
});

describe.each([
  ['is missing', undefined],
  [
    'throws',
    () => {
      throw new TypeError('Cannot define property stack, object is not extensible');
    },
  ],
])('when Error.captureStackTrace %s', (_name, replacement) => {
  const original = Object.getOwnPropertyDescriptor(Error, 'captureStackTrace');

  // Replaced for the call only: Jest uses it too.
  async function settle(call) {
    Object.defineProperty(Error, 'captureStackTrace', { ...original, value: replacement });
    try {
      return await call().then(
        () => undefined,
        (reason) => reason,
      );
    } finally {
      Object.defineProperty(Error, 'captureStackTrace', original);
    }
  }

  afterEach(() => {
    expect(Object.getOwnPropertyDescriptor(Error, 'captureStackTrace')).toEqual(original);
  });

  test('a REST call rejects with its own error', async () => {
    const client = rest();
    const error = await settle(() => client.stock.intraday.quote('2330'));
    expect(error.code).toBe(2003);
    expect(error.status).toBe(404);
    expect(Object.keys(error)).toEqual(FIELDS);
  });

  test('connect() still connects, and rejects with its own error', async () => {
    const { stock } = websocket();
    stock.on('error', () => {});
    const error = await settle(() => stock.connect());
    expect(error.code).toBe(3002);
    expect(Object.keys(error)).toEqual(FIELDS);
  });

  test('measureLatency() rejects with its own error', async () => {
    const { stock } = websocket();
    const error = await settle(() => stock.measureLatency());
    expect(error.code).toBe(2010);
  });
});
