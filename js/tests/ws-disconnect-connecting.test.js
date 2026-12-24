/**
 * `disconnect()` while `connect()` is still opening the connection or waiting
 * for the server's authentication verdict: it aborts that `connect()` at once
 * (#477). Also `disconnect()` and `connect()` called from an `error` listener.
 */

const net = require('net');
const { WebSocketServer } = require('ws');
const { WebSocketClient } = require('../');

const PRODUCTS = ['stock', 'futopt'];

/** Far below the 10 s authentication timeout, with room for a busy machine. */
const PROMPT_MS = 3000;

const CLIENT_CLOSE = { code: 1000, reason: 'Normal closure', intent: 'client', willReconnect: false };
const LOST = expect.objectContaining({ intent: 'network', willReconnect: true });
const AUTH_DATA = { message: 'Authenticated successfully' };

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function waitFor(predicate, what, timeoutMs = 5000) {
  const deadline = Date.now() + timeoutMs;
  while (!predicate()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await sleep(10);
  }
}

/**
 * Leaves the `auth` of the connections numbered in `silent` (from 1)
 * unanswered, rejects it for those in `rejected`, and acks the others.
 * Refuses the first `refused` upgrades, which do not count as connections.
 * `auths` counts the auth frames received.
 */
function startServer({ silent = [], rejected = [], refused = 0 } = {}) {
  return new Promise((resolve) => {
    let upgrades = 0;
    const verifyClient = () => {
      upgrades += 1;
      return upgrades > refused;
    };
    const wss = new WebSocketServer({ host: '127.0.0.1', port: 0, verifyClient });
    wss.sockets = [];
    wss.auths = 0;
    wss.on('connection', (socket) => {
      const number = wss.sockets.push(socket);
      socket.on('error', () => {});
      socket.on('message', (raw) => {
        if (JSON.parse(raw.toString()).event !== 'auth') return;
        wss.auths += 1;
        if (silent.includes(number)) return;
        if (rejected.includes(number)) {
          socket.send(JSON.stringify({ event: 'error', code: 1000, data: { message: 'Invalid API key' } }));
          return;
        }
        socket.send(JSON.stringify({ event: 'authenticated', data: AUTH_DATA }));
      });
    });
    wss.on('listening', () => resolve(wss));
  });
}

function closeServer(wss) {
  for (const socket of wss.clients) socket.terminate();
  return new Promise((resolve) => wss.close(resolve));
}

const EVENTS = ['connect', 'authenticated', 'unauthenticated', 'disconnect', 'reconnect', 'error'];

function makeClient(product, port, options = {}) {
  const ws = new WebSocketClient({ apiKey: 'test-key', baseUrl: `ws://127.0.0.1:${port}`, ...options })[product];
  const events = [];
  for (const name of EVENTS) ws.on(name, (arg) => events.push([name, arg]));
  return { ws, events };
}

/** How `connect()` settled, and when. */
const outcome = (connecting) =>
  connecting.then(
    (data) => ({ data, at: Date.now() }),
    (err) => ({ code: err.code, message: err.message, at: Date.now() }),
  );

const names = (events) => events.map(([name]) => name);
const disconnects = (events) => events.filter(([name]) => name === 'disconnect').map(([, arg]) => arg);

describe.each(PRODUCTS)('%s: disconnect() before connect() settles (#477)', (product) => {
  let wss;
  let ws;
  let events;

  async function setup(serverOptions, clientOptions) {
    wss = await startServer(serverOptions);
    ({ ws, events } = makeClient(product, wss.address().port, clientOptions));
  }

  afterEach(async () => {
    ws.disconnect();
    await closeServer(wss);
  });

  test('a server that does not answer auth: connect() rejects with 2010 at once, reported once', async () => {
    await setup({ silent: [1] });
    const connecting = outcome(ws.connect());
    await waitFor(() => wss.auths === 1, 'the auth frame');

    const at = Date.now();
    ws.disconnect();
    ws.disconnect();
    const result = await connecting;

    expect(result).toMatchObject({ code: 2010, message: expect.stringMatching(/^Connection aborted/) });
    expect(result.at - at).toBeLessThan(PROMPT_MS);
    expect(ws.isConnected).toBe(false);
    expect(ws.isClosed).toBe(true);
    await waitFor(() => wss.sockets[0].readyState === wss.sockets[0].CLOSED, 'the socket to close', PROMPT_MS);
    await sleep(300);
    expect(events).toEqual([['connect', undefined], ['disconnect', CLIENT_CLOSE]]);
  }, 20000);

  test('connect() right after it opens a working connection', async () => {
    await setup({ silent: [1] });
    const first = outcome(ws.connect());
    await waitFor(() => wss.auths === 1, 'the auth frame');

    const at = Date.now();
    ws.disconnect();
    const second = await outcome(ws.connect());

    expect(await first).toMatchObject({ code: 2010 });
    expect(second.data).toEqual(AUTH_DATA);
    expect(second.at - at).toBeLessThan(PROMPT_MS);
    expect(ws.isConnected).toBe(true);
    expect(wss.sockets).toHaveLength(2);
    expect(await ws.measureLatency(1).catch((err) => err.code)).toBe(3001); // sent, not refused
    expect(names(events).filter((name) => name === 'disconnect')).toHaveLength(1);
    expect(names(events)).not.toContain('error');
  }, 20000);

  test('connect() from the disconnect listener opens a working connection', async () => {
    await setup({ silent: [1] });
    let second;
    ws.once('disconnect', () => {
      second = outcome(ws.connect());
    });
    const first = outcome(ws.connect());
    await waitFor(() => wss.auths === 1, 'the auth frame');
    ws.disconnect();

    await waitFor(() => second !== undefined, 'the disconnect event', PROMPT_MS);
    expect(await first).toMatchObject({ code: 2010 });
    expect((await second).data).toEqual(AUTH_DATA);
    expect(ws.isConnected).toBe(true);
  }, 20000);

  test('in the same tick as connect(): 2010, one disconnect', async () => {
    await setup({ silent: [1] });
    const connecting = outcome(ws.connect());
    const at = Date.now();
    ws.disconnect();

    const result = await connecting;
    expect(result.code).toBe(2010);
    expect(result.at - at).toBeLessThan(PROMPT_MS);
    await sleep(300);
    // `connect` only if the socket opened before the abort.
    expect(events.filter(([name]) => name !== 'connect')).toEqual([['disconnect', CLIENT_CLOSE]]);
    expect(ws.isClosed).toBe(true);
  }, 20000);
});

test.each(PRODUCTS)('%s: a server that accepts but never upgrades: 2010 at once, no connect event (#477)', async (product) => {
  const sockets = [];
  const server = net.createServer((socket) => {
    socket.on('error', () => {});
    socket.resume();
    sockets.push(socket);
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { ws, events } = makeClient(product, server.address().port);
  try {
    const connecting = outcome(ws.connect());
    await waitFor(() => sockets.length === 1, 'the TCP connection');
    const at = Date.now();
    ws.disconnect();
    const result = await connecting;
    expect(result.code).toBe(2010);
    expect(result.at - at).toBeLessThan(PROMPT_MS);
    await sleep(300);
    expect(events).toEqual([['disconnect', CLIENT_CLOSE]]);
  } finally {
    ws.disconnect();
    for (const socket of sockets) socket.destroy();
    await new Promise((resolve) => server.close(resolve));
  }
}, 40000);

describe.each(PRODUCTS)('%s: disconnect() and connect() from an error listener', (product) => {
  let wss;
  let ws;
  let events;

  async function setup(serverOptions, clientOptions) {
    wss = await startServer(serverOptions);
    ({ ws, events } = makeClient(product, wss.address().port, clientOptions));
  }

  afterEach(async () => {
    ws.disconnect();
    await closeServer(wss);
  });

  // A listener acts on `this`, the client it was added to, not on `ws`: when a
  // test ends, its connection may still be reported lost (3002) after the next
  // test has assigned `ws`, whose connect() it would then abort (#515).

  // The first connect() fails: the server does not answer auth in time.
  const FAILS = [{ silent: [1] }, { authTimeoutMs: 1000 }];

  test('connect() failed, disconnect(): still rejects with the failure, nothing more is reported', async () => {
    await setup(...FAILS);
    ws.on('error', function onError() {
      this.disconnect();
    });

    expect(await outcome(ws.connect())).toMatchObject({ code: 3001 });
    await sleep(500);
    expect(names(events)).toEqual(['connect', 'error']);

    expect((await outcome(ws.connect())).data).toEqual(AUTH_DATA);
  });

  test('connect() failed, connect(): the new one connects', async () => {
    await setup(...FAILS);
    let second;
    ws.once('error', function onError() {
      second = outcome(this.connect());
    });

    expect(await outcome(ws.connect())).toMatchObject({ code: 3001 });
    expect((await second).data).toEqual(AUTH_DATA);
    expect(ws.isConnected).toBe(true);
    expect(names(events)).toEqual(['connect', 'error', 'connect', 'authenticated']);
  });

  // A connect() from the listener replaces the failed one, which still
  // rejects with why it failed, not as aborted (2010) (#515).
  test.each([
    ['the server refuses the connection', { refused: 1 }, 'error', 3002],
    ['the credentials are rejected', { rejected: [1] }, 'unauthenticated', 2002],
  ])('connect() failed as %s, connect(): both settle as they should', async (_why, serverOptions, event, code) => {
    await setup(serverOptions);
    let second;
    ws.once(event, function onFailure() {
      second = outcome(this.connect());
    });

    expect(await outcome(ws.connect())).toMatchObject({ code });
    expect((await second).data).toEqual(AUTH_DATA);
    expect(ws.isConnected).toBe(true);
  });

  // Connected, then dropped: `error` 3002 comes first, before `disconnect`.
  test('connection lost, disconnect(): ends without a connection being restored', async () => {
    await setup({}, { reconnect: { initialDelayMs: 1000, maxDelayMs: 1000 } });
    ws.once('error', function onError() {
      this.disconnect();
    });
    await ws.connect();
    wss.sockets[0].terminate();

    await waitFor(() => disconnects(events).length === 2, 'the last disconnect event');
    await sleep(1500); // past the reconnect delay
    expect(events.filter(([name]) => name === 'error')).toEqual([['error', expect.objectContaining({ code: 3002 })]]);
    expect(disconnects(events)).toEqual([LOST, CLIENT_CLOSE]);
    expect(names(events).at(-1)).toBe('disconnect');
    expect(wss.sockets).toHaveLength(1);
    expect(ws.isClosed).toBe(true);
  });

  test('connection lost, connect(): 2011, as disconnect has not been delivered; the reconnect goes on', async () => {
    await setup({}, { reconnect: { initialDelayMs: 100, maxDelayMs: 100 } });
    let second;
    ws.once('error', function onError() {
      second = outcome(this.connect());
    });
    await ws.connect();
    wss.sockets[0].terminate();

    await waitFor(() => second !== undefined, 'the error event');
    expect(await second).toMatchObject({ code: 2011 });
    await waitFor(() => names(events).filter((name) => name === 'authenticated').length === 2, 'the reconnect');
    expect(ws.isConnected).toBe(true);
    expect(wss.sockets).toHaveLength(2);
  });

  // The first reconnect attempt then fails with 3001.
  const RETRY_FAILS = [
    { silent: [2] },
    { authTimeoutMs: 1000, reconnect: { initialDelayMs: 1000, maxDelayMs: 1000 } },
  ];

  test('reconnect attempt failed, disconnect(): stops reconnecting, disconnect reported once more', async () => {
    await setup(...RETRY_FAILS);
    ws.on('error', function onError(err) {
      if (err.code === 3001) this.disconnect();
    });
    await ws.connect();
    wss.sockets[0].terminate();

    await waitFor(() => disconnects(events).length === 2, 'the last disconnect event');
    await sleep(1500); // past the reconnect delay
    expect(disconnects(events)).toEqual([LOST, CLIENT_CLOSE]);
    expect(names(events).at(-1)).toBe('disconnect');
    expect(wss.sockets).toHaveLength(2);
    expect(ws.isClosed).toBe(true);
  });

  test('reconnect attempt failed, connect(): resolves with the next attempt', async () => {
    await setup(...RETRY_FAILS);
    let joined;
    ws.on('error', function onError(err) {
      if (err.code === 3001) joined = outcome(this.connect());
    });
    await ws.connect();
    wss.sockets[0].terminate();

    await waitFor(() => joined !== undefined, 'the error event');
    expect((await joined).data).toEqual(AUTH_DATA);
    expect(ws.isConnected).toBe(true);
    expect(wss.sockets).toHaveLength(3);
  });
});
