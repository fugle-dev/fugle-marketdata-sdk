/**
 * `disconnect()` while the server has stopped reading and commands wait for
 * room in the outbound queue: it does not wait for them (#465).
 */

const { spawn } = require('child_process');
const path = require('path');
const { WebSocketServer } = require('ws');
const { WebSocketClient } = require('../');

const PKG = path.resolve(__dirname, '..');
const PRODUCTS = ['stock', 'futopt'];

/** More than the socket buffers of both ends hold. */
const BIG = 32 * 1024 * 1024;
/** More than the outbound queue holds. */
const COMMANDS = 80;
/** `disconnect()`'s timeout, and what a busy machine may add to it. */
const TIMEOUT_MS = 5000;
const SLACK_MS = 3000;
/** When `disconnect()` is called again. */
const REPEAT_MS = 2000;

const CLIENT_CLOSE = { code: 1000, reason: 'Normal closure', intent: 'client', willReconnect: false };

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function waitFor(predicate, what, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (!predicate()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await sleep(10);
  }
}

/** Acks `auth`; does not read on from the first `deaf` connections. */
function startServer({ deaf = 1 } = {}) {
  return new Promise((resolve) => {
    const wss = new WebSocketServer({ host: '127.0.0.1', port: 0 });
    wss.sockets = [];
    wss.symbols = [];
    wss.on('connection', (socket) => {
      const silent = wss.sockets.push(socket) <= deaf;
      socket.on('error', () => {});
      socket.on('message', (raw) => {
        const frame = JSON.parse(raw.toString());
        if (frame.event === 'subscribe') wss.symbols.push(frame.data.symbol);
        if (frame.event !== 'auth') return;
        socket.send(JSON.stringify({ event: 'authenticated', data: {} }));
        if (silent) socket.pause();
      });
    });
    wss.on('listening', () => resolve(wss));
  });
}

function closeServer(wss) {
  for (const socket of wss.clients) socket.terminate();
  return new Promise((resolve) => wss.close(resolve));
}

const urlOf = (wss) => `ws://127.0.0.1:${wss.address().port}`;

function subscribe(ws, count) {
  for (let i = 0; i < count; i += 1) ws.subscribe({ channel: 'trades', symbol: `S${i}` });
}

/** Run `body(ws, wss, events)` on a connected client. */
async function withClient(product, serverOptions, body) {
  const wss = await startServer(serverOptions);
  const ws = new WebSocketClient({ apiKey: 'test-key', baseUrl: urlOf(wss) })[product];
  try {
    const events = [];
    for (const name of ['disconnect', 'reconnect', 'error']) ws.on(name, (arg) => events.push([name, arg]));
    await ws.connect();
    await body(ws, wss, events);
  } finally {
    ws.disconnect();
    await closeServer(wss);
  }
}

/** Get the writer stuck in a frame, and commands waiting behind it. */
async function stall(ws) {
  ws.ping({ filler: 'x'.repeat(BIG) });
  // Settles once the big frame is queued: making it takes a debug build
  // seconds on a busy machine.
  await ws.measureLatency(1).catch(() => {});
  subscribe(ws, COMMANDS);
  await sleep(500);
}

// The cases mostly wait, so they run side by side.
describe('disconnect() while commands wait for a server that does not read (#465)', () => {
  test.concurrent.each(PRODUCTS)('%s: closes within its timeout, reported once', async (product) => {
    await withClient(product, {}, async (ws, wss, events) => {
      await stall(ws);
      const latency = ws.measureLatency(60000).then(() => 'measured', (err) => err.code);
      await sleep(50);

      const at = Date.now();
      expect(ws.disconnect()).toBeUndefined();
      expect(() => subscribe(ws, 1)).toThrow(expect.objectContaining({ code: 2001 }));
      // A repeated call does not start the timeout over.
      await sleep(REPEAT_MS);
      ws.disconnect();
      await waitFor(() => events.length > 0, 'the disconnect event', TIMEOUT_MS + SLACK_MS);
      const took = Date.now() - at;
      expect(took).toBeGreaterThanOrEqual(TIMEOUT_MS - 100);
      expect(took).toBeLessThan(TIMEOUT_MS + REPEAT_MS - 100);
      expect(ws.isClosed).toBe(true);
      expect(await latency).toBe(2010); // never sent

      // Reading on, the server finds the connection gone.
      wss.sockets[0].resume();
      await waitFor(() => wss.sockets[0].readyState === wss.sockets[0].CLOSED, 'the socket to close', SLACK_MS);
      await sleep(200);
      expect(events).toEqual([['disconnect', CLIENT_CLOSE]]);
    });
  }, 30000);

  test.concurrent.each(PRODUCTS)('%s: connect() right after it opens a working connection', async (product) => {
    await withClient(product, {}, async (ws, wss, events) => {
      await stall(ws);
      ws.disconnect();
      await ws.connect();
      ws.subscribe({ channel: 'trades', symbol: '2330' });
      await waitFor(() => wss.symbols.length > 0, 'the subscribe', SLACK_MS);
      // None of the commands given up on reaches the new connection.
      expect(wss.symbols).toEqual(['2330']);
      expect(events).toEqual([['disconnect', CLIENT_CLOSE]]);
    });
  }, 30000);

  test.concurrent.each(PRODUCTS)('%s: a connection lost meanwhile is not reconnected', async (product) => {
    await withClient(product, {}, async (ws, wss, events) => {
      await stall(ws);
      ws.disconnect();
      await sleep(1000);
      wss.sockets[0].terminate();
      await waitFor(() => ws.isClosed, 'the close', TIMEOUT_MS + SLACK_MS);
      await sleep(500);
      expect(events.filter(([name]) => name === 'disconnect')).toHaveLength(1);
      expect(events.filter(([name]) => name === 'reconnect')).toHaveLength(0);
      expect(wss.sockets).toHaveLength(1);
    });
  }, 30000);

  test.concurrent.each(PRODUCTS)('%s: a client collected meanwhile lets the process exit', async (product) => {
    const wss = await startServer();
    try {
      const child = spawn(process.execPath, ['--expose-gc', '-e', `
        const { WebSocketClient } = require('./');
        const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
        let collected = 0;
        const registry = new FinalizationRegistry(() => { collected += 1; });
        (async () => {
          await (async () => {
            const client = new WebSocketClient({ apiKey: 'k', baseUrl: process.env.URL });
            registry.register(client, 0);
            const ws = client[${JSON.stringify(product)}];
            await ws.connect();
            registry.register(ws, 0);
            ws.ping({ filler: 'x'.repeat(${BIG}) });
            await ws.measureLatency(1).catch(() => {});
            for (let i = 0; i < ${COMMANDS}; i += 1) ws.subscribe({ channel: 'trades', symbol: 'S' + i });
          })();
          await sleep(500);
          for (let i = 0; i < 200 && collected < 2; i += 1) { global.gc(); await sleep(5); }
          console.log('COLLECTED ' + collected);
        })();
      `], { cwd: PKG, env: { ...process.env, URL: urlOf(wss) }, stdio: ['ignore', 'pipe', 'inherit'] });
      let stdout = '';
      child.stdout.on('data', (chunk) => { stdout += chunk; });
      const timer = setTimeout(() => child.kill('SIGKILL'), 20000);
      const code = await new Promise((resolve) => child.on('exit', resolve));
      clearTimeout(timer);
      expect({ code, stdout }).toEqual({ code: 0, stdout: 'COLLECTED 2\n' });
    } finally {
      await closeServer(wss);
    }
  }, 30000);
});

/**
 * More commands than the queue holds, to a server that reads: they are sent
 * in order. The last ones may be missing, as the Close frame can overtake
 * what is still in the outbound queue (#478).
 */
test.each(PRODUCTS)('%s: commands made before disconnect() are sent before it closes', async (product) => {
  await withClient(product, { deaf: 0 }, async (ws, wss, events) => {
    const count = 200;
    subscribe(ws, count);
    ws.disconnect();
    await waitFor(() => events.length > 0, 'the disconnect event', SLACK_MS);
    await waitFor(() => wss.sockets[0].readyState === wss.sockets[0].CLOSED, 'the socket to close', SLACK_MS);
    expect(wss.symbols.length).toBeGreaterThanOrEqual(count - 65);
    expect(wss.symbols).toEqual(wss.symbols.map((_, i) => `S${i}`));
    expect(events).toEqual([['disconnect', CLIENT_CLOSE]]);
  });
});
