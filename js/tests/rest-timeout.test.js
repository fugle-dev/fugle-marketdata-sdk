/**
 * `requestTimeoutMs` of `RestClient` (#444).
 */

const { execFile } = require('child_process');
const http = require('http');
const net = require('net');
const path = require('path');
const { RestClient } = require('..');

const ENTRY = JSON.stringify(path.join(__dirname, '..'));

const listen = (server) =>
  new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve(server.address().port)));

describe('requestTimeoutMs', () => {
  const closing = [];
  afterEach(() => Promise.all(closing.splice(0).map((close) => close())));

  /** A server that reads what it is sent and never answers. */
  async function silentServer() {
    const sockets = [];
    const received = [];
    const server = net.createServer((socket) => {
      sockets.push(socket);
      socket.on('error', () => {});
      socket.on('data', (chunk) => received.push(chunk.toString()));
    });
    const port = await listen(server);
    closing.push(() => {
      sockets.forEach((socket) => socket.destroy());
      return new Promise((resolve) => server.close(resolve));
    });
    return { port, received };
  }

  test('a request without an answer rejects with code 3001', async () => {
    const { port, received } = await silentServer();
    const client = new RestClient({ apiKey: 'k', baseUrl: `http://127.0.0.1:${port}`, requestTimeoutMs: 1000 });
    const start = Date.now();
    const error = await client.stock.intraday.quote({ symbol: '2330' }).then(() => null, (e) => e);
    const took = Date.now() - start;
    expect(error).toMatchObject({ code: 3001, sourceKind: 'network' });
    expect(took).toBeGreaterThanOrEqual(900);
    expect(took).toBeLessThan(10000);
    expect(received.join('')).toContain('GET /v1.0/stock/intraday/quote/2330 ');
  }, 30000);

  test.each([[{}], [{ requestTimeoutMs: null }], [{ requestTimeoutMs: 10000 }]])(
    'a slow answer within the timeout arrives: %j',
    async (options) => {
      const server = http.createServer((_request, response) => {
        setTimeout(() => {
          response.setHeader('Content-Type', 'application/json');
          response.setHeader('Connection', 'close');
          response.end(JSON.stringify({ symbol: '2330' }));
        }, 1200);
      });
      const port = await listen(server);
      closing.push(() => new Promise((resolve) => server.close(resolve)));
      const client = new RestClient({ apiKey: 'k', baseUrl: `http://127.0.0.1:${port}`, ...options });
      expect(await client.stock.intraday.quote({ symbol: '2330' })).toEqual({ symbol: '2330' });
    },
    30000,
  );

  test.each([0, -1, 0.5, 1e-7, 5e-324, NaN, Infinity, -Infinity, -1e300])('%p throws code 1004', (requestTimeoutMs) => {
    let error;
    try {
      new RestClient({ apiKey: 'k', requestTimeoutMs });
    } catch (e) {
      error = e;
    }
    expect(error).toMatchObject({
      code: 1004,
      message: expect.stringMatching(/requestTimeoutMs must be at least 1, got (.*)$/),
    });
    expect(error.message.split(', got ')[1]).toBe(String(requestTimeoutMs));
  });

  test.each([1, Number.MAX_SAFE_INTEGER])('%p is accepted', (requestTimeoutMs) => {
    expect(() => new RestClient({ apiKey: 'k', requestTimeoutMs })).not.toThrow();
  });

  test('a proxy that does not answer counts', async () => {
    const { port, received } = await silentServer();
    const env = Object.fromEntries(
      Object.entries(process.env).filter(([name]) => !name.toLowerCase().endsWith('_proxy')),
    );
    const script = `
      const { RestClient } = require(${ENTRY});
      const client = new RestClient({ apiKey: 'k', baseUrl: 'http://proxied.test:8080', requestTimeoutMs: 1000 });
      const start = Date.now();
      client.stock.intraday.quote({ symbol: '2330' })
        .catch((error) => console.log(JSON.stringify([error.code, Date.now() - start])));
    `;
    const out = await new Promise((resolve, reject) => {
      execFile(
        process.execPath,
        ['-e', script],
        { env: { ...env, HTTP_PROXY: `http://127.0.0.1:${port}` }, timeout: 20000 },
        (error, stdout, stderr) => (error ? reject(new Error(`${error.message}\n${stderr}`)) : resolve(stdout)),
      );
    });
    const [code, took] = JSON.parse(out);
    expect(code).toBe(3001);
    expect(took).toBeGreaterThanOrEqual(900);
    expect(took).toBeLessThan(10000);
    expect(received.join('')).toContain('CONNECT proxied.test:8080 ');
  }, 30000);
});
