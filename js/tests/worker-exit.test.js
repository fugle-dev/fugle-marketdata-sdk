/**
 * A `worker_threads` worker that ends takes nothing else with it, and leaves
 * nothing behind (#519): the process and its other threads go on, and the
 * WebSocket connections the worker made are closed and not made again.
 *
 * Each case runs in a child process (fixtures/worker-exit-child.js), as what
 * went wrong was the whole process aborting. The servers live here.
 */

const { spawn } = require('child_process');
const http = require('http');
const path = require('path');
const { WebSocketServer } = require('ws');

const PKG = path.resolve(__dirname, '..');
const CHILD = path.join(__dirname, 'fixtures', 'worker-exit-child.js');

/**
 * From the worker's end to its connections being closed, with room for a busy
 * machine. Shorter than what closes them otherwise: `disconnect()`'s 5 s
 * timeout, and the end of the child, 3 s after the worker's.
 */
const CLOSED_MS = 2000;

const WAYS = ['terminate()', 'process.exit()', 'uncaught exception'];
const EXIT_CODES = { 'terminate()': 1, 'process.exit()': 3, 'uncaught exception': 1 };
/** Each with how many connections `target` has made by then, stock and futopt. */
const STATES = {
  'REST requests in flight': 0,
  'measureLatency() in flight': 2,
  'connect() in progress': 2,
  connected: 2,
  'waiting to reconnect': 2,
  'reconnect attempt in progress': 4,
  'disconnect() in progress': 2,
  'command waiting for the server': 2,
};
/** The server then stops reading, so it sees a close only once it reads on. */
const STALLED = ['disconnect() in progress', 'command waiting for the server'];

/** Answers requests, those of `target` only once `release()` is called. */
async function startRest() {
  const server = http.createServer((req, res) => {
    const answer = () => {
      res.setHeader('content-type', 'application/json');
      res.end('{}');
    };
    if (req.headers['x-api-key'] === 'target') server.held.push(answer);
    else answer();
  });
  server.held = [];
  server.release = () => server.held.forEach((answer) => answer());
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  return server;
}

/**
 * Acks auth and answers pings, except as `state` needs of `target`.
 * `connections` has one entry per connection that sent its auth frame.
 */
async function startStream(state) {
  const wss = new WebSocketServer({ host: '127.0.0.1', port: 0 });
  wss.connections = [];
  wss.stalled = [];
  wss.on('connection', (socket, req) => {
    let entry;
    socket.on('error', () => {});
    socket.on('close', (code) => {
      if (entry) Object.assign(entry, { closedAt: Date.now(), code });
    });
    socket.on('message', (raw) => {
      const { event, data } = JSON.parse(raw.toString());
      if (event === 'auth') {
        const owner = data.apikey;
        const before = wss.connections.filter((c) => c.owner === owner && c.path === req.url).length;
        entry = { owner, path: req.url, at: Date.now(), closedAt: null };
        wss.connections.push(entry);
        if (owner === 'target') {
          if (state === 'connect() in progress') return;
          if (state === 'reconnect attempt in progress' && before > 0) return;
        }
        socket.send(JSON.stringify({ event: 'authenticated', data: {} }));
        if (owner === 'target' && STALLED.includes(state)) {
          socket.pause();
          wss.stalled.push(socket);
        }
        if (owner === 'target' && /reconnect/.test(state)) setTimeout(() => socket.terminate(), 50);
      }
      if (event === 'ping' && !(entry.owner === 'target' && /measureLatency/.test(state))) {
        socket.send(JSON.stringify({ event: 'pong', data }));
      }
    });
  });
  await new Promise((resolve) => wss.on('listening', resolve));
  return wss;
}

function run(args, { onStep = () => {}, timeoutMs = 20000 } = {}) {
  return new Promise((resolve) => {
    const child = spawn(process.execPath, args, { cwd: PKG, stdio: ['ignore', 'pipe', 'pipe'] });
    const steps = {};
    let buffered = '';
    let stderr = '';
    child.stdout.on('data', (chunk) => {
      buffered += chunk;
      const lines = buffered.split('\n');
      buffered = lines.pop();
      for (const line of lines.filter(Boolean)) {
        const { step, ...more } = JSON.parse(line);
        steps[step] = { ...more, at: Date.now() };
        onStep(step);
      }
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
    });
    const timer = setTimeout(() => child.kill('SIGKILL'), timeoutMs);
    child.on('close', (code, signal) => {
      clearTimeout(timer);
      resolve({ code, signal, steps, stderr, at: Date.now() });
    });
  });
}

const cases = Object.keys(STATES).flatMap((state) => WAYS.map((way) => [state, way]));

test.concurrent.each(cases)('%s, worker ends by %s', async (state, way) => {
  const [rest, wss] = await Promise.all([startRest(), startStream(state)]);
  const of = (owner) => wss.connections.filter((connection) => connection.owner === owner);
  try {
    let bystanders;
    const child = await run([CHILD, JSON.stringify({
      wsUrl: `ws://127.0.0.1:${wss.address().port}`,
      restUrl: `http://127.0.0.1:${rest.address().port}`,
      state,
      way,
    })], {
      onStep: (step) => {
        // Now that `target` is gone.
        if (step === 'exited') {
          rest.release();
          setTimeout(() => wss.stalled.forEach((socket) => socket.resume()), 500);
        }
        if (step === 'done') bystanders = [...of('main'), ...of('other')].map((c) => c.closedAt);
      },
    });

    // The process outlives the worker: main thread and other worker work on.
    expect(child).toMatchObject({
      code: 0,
      signal: null,
      steps: {
        exited: { code: EXIT_CODES[way], failure: way === 'uncaught exception' ? 'left uncaught' : null },
        done: { main: true, other: true },
      },
    });
    if (state === 'REST requests in flight') {
      expect(rest.held).toHaveLength(5);
    }

    // Its connections are closed, and none is made after it ended.
    const { at } = child.steps.exited;
    expect(of('target')).toHaveLength(STATES[state]);
    for (const { closedAt } of of('target')) {
      expect(closedAt).not.toBeNull();
      expect(closedAt - at).toBeLessThan(CLOSED_MS);
    }
    // Cut off (1006) while the server was not reading. A connection still
    // waiting for it would send the rest and a Close frame once it reads on.
    if (STALLED.includes(state)) expect(of('target').map(({ code }) => code)).toEqual([1006, 1006]);

    // Nobody else's are.
    expect(bystanders).toEqual([null, null, null, null]);
  } finally {
    rest.closeAllConnections();
    rest.close();
    for (const socket of wss.clients) socket.terminate();
    wss.close();
  }
}, 60000);

describe('the main thread ends as before', () => {
  const script = (body) => `
    const { RestClient, WebSocketClient } = require('./');
    const say = (step) => console.log(JSON.stringify({ step }));
    const [wsUrl, restUrl] = process.argv.slice(1);
    const { stock } = new WebSocketClient({ apiKey: 'main', baseUrl: wsUrl });
    const rest = new RestClient({ apiKey: 'target', baseUrl: restUrl });
    ${body}
  `;

  test.concurrent.each([
    ['with an open connection', 'stock.connect().then(() => { say("exiting"); process.exit(0); });', 1],
    [
      'with a request in flight',
      'rest.stock.intraday.quote("2330"); setTimeout(() => { say("exiting"); process.exit(0); }, 100);',
      0,
    ],
  ])('process.exit() %s ends at once', async (_name, body, connections) => {
    const [rest, wss] = await Promise.all([startRest(), startStream('connected')]);
    try {
      const child = await run(['-e', script(body), `ws://127.0.0.1:${wss.address().port}`, `http://127.0.0.1:${rest.address().port}`]);
      expect(child).toMatchObject({ code: 0, signal: null });
      expect(child.at - child.steps.exiting.at).toBeLessThan(CLOSED_MS);
      expect(wss.connections).toHaveLength(connections);
    } finally {
      rest.closeAllConnections();
      rest.close();
      for (const socket of wss.clients) socket.terminate();
      wss.close();
    }
  }, 60000);
});
