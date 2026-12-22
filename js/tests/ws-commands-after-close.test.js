/**
 * `ping()`, `subscribe()`, `unsubscribe()` and `subscriptions()` report 2001
 * (`measureLatency()`: 2010) once a connection is over or being closed,
 * however it ended, and accept the call while a connection is being made or
 * re-made (#412). A panicked thread is covered in ws-thread-panic.test.js.
 */

const { WebSocketServer } = require('ws');
const { WebSocketClient } = require('../');

const PRODUCTS = ['stock', 'futopt'];
const COMMANDS = ['subscribe', 'unsubscribe', 'ping', 'subscriptions'];

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Acks `auth`; `server.reject` makes it refuse the credentials instead. */
function startServer() {
  return new Promise((resolve) => {
    const wss = new WebSocketServer({ host: '127.0.0.1', port: 0 });
    wss.on('connection', (socket) => {
      socket.on('message', (raw) => {
        if (JSON.parse(raw.toString()).event !== 'auth') return;
        socket.send(
          JSON.stringify(
            wss.reject
              ? { event: 'error', code: 1000, data: { message: 'Invalid authentication credentials' } }
              : { event: 'authenticated', data: {} },
          ),
        );
      });
    });
    wss.on('listening', () => resolve(wss));
  });
}

let server;
let clients;

beforeEach(async () => {
  server = await startServer();
  clients = [];
});

afterEach(async () => {
  for (const client of clients) client.disconnect();
  for (const socket of server.clients) socket.terminate();
  await new Promise((resolve) => server.close(resolve));
});

function connectable(product, options = {}) {
  const client = new WebSocketClient({
    apiKey: 'test-key',
    baseUrl: `ws://127.0.0.1:${server.address().port}`,
    ...options,
  })[product];
  client.on('error', () => {});
  clients.push(client);
  return client;
}

const call = {
  subscribe: (ws) => ws.subscribe({ channel: 'trades', symbol: '2330' }),
  unsubscribe: (ws) => ws.unsubscribe('some-id'),
  ping: (ws) => ws.ping(),
  subscriptions: (ws) => ws.subscriptions(),
};

/** The `code` each command throws, `undefined` for one that is accepted. */
function commandCodes(ws) {
  return COMMANDS.map((name) => {
    try {
      call[name](ws);
      return undefined;
    } catch (err) {
      return err.code;
    }
  });
}

const refused = COMMANDS.map(() => 2001);
const accepted = COMMANDS.map(() => undefined);

/** The commands' codes and `measureLatency()`'s, taken in the same turn. */
async function allCodes(ws) {
  const commands = commandCodes(ws);
  const latency = ws.measureLatency().then(
    () => undefined,
    (err) => err.code,
  );
  return [...commands, await latency];
}

const allRefused = [...refused, 2010];

/** Resolves with `allCodes(ws)` as seen inside the first `event` listener. */
function codesInside(ws, event) {
  return new Promise((resolve) => ws.once(event, () => resolve(allCodes(ws))));
}

describe.each(PRODUCTS)('%s commands once the connection is over', (product) => {
  it('refuses them right after disconnect(), and in its disconnect listener', async () => {
    const ws = connectable(product);
    await ws.connect();
    const inside = codesInside(ws, 'disconnect');
    ws.disconnect();

    expect(await allCodes(ws)).toEqual(allRefused);
    expect(await inside).toEqual(allRefused);
  });

  it.each([1000, 1001])('refuses them in the listener of a server close %i with no reconnect', async (code) => {
    const ws = connectable(product, { reconnect: { enabled: false } });
    await ws.connect();
    const inside = codesInside(ws, 'disconnect');
    for (const socket of server.clients) socket.close(code, 'bye');

    expect(await inside).toEqual(allRefused);
  });

  it('refuses them once reconnecting is given up', async () => {
    const ws = connectable(product, { reconnect: { maxAttempts: 1, initialDelayMs: 100, maxDelayMs: 100 } });
    await ws.connect();
    const gaveUp = new Promise((resolve) => {
      ws.on('error', (err) => err.code === 3005 && resolve(allCodes(ws)));
    });
    const port = server.address().port;
    const closed = new Promise((resolve) => server.close(resolve));
    for (const socket of server.clients) socket.terminate();

    expect(await gaveUp).toEqual(allRefused);
    await closed;
    server = new WebSocketServer({ host: '127.0.0.1', port });
  });

  it('refuses them after rejected credentials', async () => {
    server.reject = true;
    const ws = connectable(product);
    const inside = codesInside(ws, 'unauthenticated');
    await ws.connect().catch(() => {});

    expect(await inside).toEqual(allRefused);
    expect(await allCodes(ws)).toEqual(allRefused);
  });

  it('refuses them after a failed connect()', async () => {
    const ws = new WebSocketClient({ apiKey: 'test-key', baseUrl: 'ws://127.0.0.1:1' })[product];
    ws.on('error', () => {});
    await ws.connect().catch(() => {});

    expect(await allCodes(ws)).toEqual(allRefused);
  });
});

describe.each(PRODUCTS)('%s commands while a connection is being made', (product) => {
  it('accepts them during connect()', async () => {
    const ws = connectable(product);
    const connecting = ws.connect();

    expect(commandCodes(ws)).toEqual(accepted);
    await connecting;
  });

  it('accepts them on a connect() made right after disconnect()', async () => {
    const ws = connectable(product);
    await ws.connect();
    ws.disconnect();
    const connecting = ws.connect();

    expect(commandCodes(ws)).toEqual(accepted);
    await connecting;
  });

  it('accepts them while reconnecting', async () => {
    const ws = connectable(product, { reconnect: { initialDelayMs: 2000, maxDelayMs: 2000 } });
    await ws.connect();
    const inside = new Promise((resolve) => ws.once('disconnect', () => resolve(commandCodes(ws))));
    for (const socket of server.clients) socket.terminate();

    expect(await inside).toEqual(accepted);
    await sleep(300);
    expect(commandCodes(ws)).toEqual(accepted);
  });
});
