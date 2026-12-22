/**
 * REST and WebSocket go through the proxy named in the environment.
 *
 * The environment is read once per process, so each client runs in a child
 * process started with its own. `proxied.test` resolves nowhere: a request
 * reaches the loopback server only if the proxy received the name.
 */

const { execFile } = require('child_process');
const http = require('http');
const net = require('net');
const path = require('path');
const { WebSocketServer } = require('ws');

const AUTHORIZATION = `Basic ${Buffer.from('proxyuser:sekret@pass').toString('base64')}`;
const ENTRY = JSON.stringify(path.join(__dirname, '..'));

const REST = `
  const { RestClient } = require(${ENTRY});
  const client = new RestClient({ apiKey: 'k', baseUrl: process.argv[1] });
  client.stock.intraday.quote({ symbol: '2330' })
    .then((quote) => console.log('symbol', quote.symbol))
    .catch((error) => console.log('failed', error.message));
`;

const WEBSOCKET = `
  const { WebSocketClient } = require(${ENTRY});
  const ws = new WebSocketClient({ apiKey: 'test-key', baseUrl: process.argv[1] }).stock;
  ws.connect()
    .then(() => { console.log('connected'); ws.disconnect(); })
    .catch((error) => console.log('failed', (error && error.message) || String(error)));
`;

const listen = (server) =>
  new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve(server.address().port)));

/** A CONNECT proxy that opens every tunnel to 127.0.0.1. */
async function connectProxy() {
  const requests = [];
  const sockets = new Set();
  const server = net.createServer((client) => {
    sockets.add(client);
    client.on('error', () => {});
    let head = Buffer.alloc(0);
    const read = (chunk) => {
      head = Buffer.concat([head, chunk]);
      const end = head.indexOf('\r\n\r\n');
      if (end < 0) return;
      client.removeListener('data', read);
      const lines = head.subarray(0, end).toString().split('\r\n');
      const header = lines.find((line) => line.startsWith('Proxy-Authorization: '));
      requests.push([lines[0], header && header.slice('Proxy-Authorization: '.length)]);
      const port = Number(lines[0].split(' ')[1].split(':').pop());
      const upstream = net.connect(port, '127.0.0.1', () => {
        client.write('HTTP/1.1 200 Connection established\r\n\r\n');
        client.pipe(upstream).pipe(client);
      });
      sockets.add(upstream);
      upstream.on('error', () => client.destroy());
    };
    client.on('data', read);
  });
  const port = await listen(server);
  return {
    address: `127.0.0.1:${port}`,
    requests,
    close: () => {
      sockets.forEach((socket) => socket.destroy());
      return new Promise((resolve) => server.close(resolve));
    },
  };
}

/** Run `script` in a child whose only proxy variables are `variables`. */
function run(script, url, variables) {
  const env = Object.fromEntries(
    Object.entries(process.env).filter(([name]) => !name.toLowerCase().endsWith('_proxy')),
  );
  return new Promise((resolve, reject) => {
    execFile(
      process.execPath,
      ['-e', script, url],
      { env: { ...env, ...variables }, timeout: 20000 },
      (error, stdout, stderr) => (error ? reject(new Error(`${error.message}\n${stderr}`)) : resolve(stdout + stderr)),
    );
  });
}

describe('proxy environment variables', () => {
  let proxy;
  const userProxy = () => `http://proxyuser:sekret%40pass@${proxy.address}`;

  beforeEach(async () => {
    proxy = await connectProxy();
  });

  afterEach(() => proxy.close());

  test('REST goes through HTTP_PROXY', async () => {
    const server = http.createServer((request, response) => {
      response.setHeader('Content-Type', 'application/json');
      response.setHeader('Connection', 'close');
      response.end(JSON.stringify({ symbol: '2330' }));
    });
    const port = await listen(server);
    try {
      const out = await run(REST, `http://proxied.test:${port}`, { HTTP_PROXY: userProxy() });
      expect(out).toContain('symbol 2330');
      expect(proxy.requests).toEqual([[`CONNECT proxied.test:${port} HTTP/1.1`, AUTHORIZATION]]);
    } finally {
      await new Promise((resolve) => server.close(resolve));
    }
  }, 30000);

  test('WebSocket goes through http_proxy', async () => {
    const wss = new WebSocketServer({ host: '127.0.0.1', port: 0 });
    wss.on('connection', (socket) => {
      socket.on('message', () => socket.send(JSON.stringify({ event: 'authenticated' })));
    });
    await new Promise((resolve) => wss.on('listening', resolve));
    const { port } = wss.address();
    try {
      const out = await run(WEBSOCKET, `ws://proxied.test:${port}`, { http_proxy: userProxy() });
      expect(out).toContain('connected');
      expect(out).not.toMatch(/sekret|proxyuser/);
      expect(proxy.requests).toEqual([[`CONNECT proxied.test:${port} HTTP/1.1`, AUTHORIZATION]]);
    } finally {
      wss.clients.forEach((socket) => socket.terminate());
      await new Promise((resolve) => wss.close(resolve));
    }
  }, 30000);

  test('NO_PROXY connects directly', async () => {
    const out = await run(REST, 'http://proxied.invalid:1', {
      HTTP_PROXY: userProxy(),
      NO_PROXY: '.invalid',
    });
    expect(out).toContain('failed');
    expect(out).not.toContain('via proxy');
    expect(proxy.requests).toEqual([]);
  }, 30000);
});
