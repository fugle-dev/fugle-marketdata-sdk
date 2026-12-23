/**
 * A server certificate the client rejects is code 2013 with sourceKind auth,
 * over REST and WebSocket (#456). Needs the openssl command for the
 * certificate; skipped without it.
 */

const { execFileSync } = require('child_process');
const fs = require('fs');
const https = require('https');
const os = require('os');
const path = require('path');
const { RestClient, WebSocketClient } = require('..');

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'fugle-tls-'));
let openssl = true;
try {
  execFileSync('openssl', [
    'req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1', '-subj', '/CN=loopback',
    '-keyout', path.join(dir, 'key.pem'), '-out', path.join(dir, 'cert.pem'),
  ], { stdio: 'ignore' });
} catch {
  openssl = false;
}

(openssl ? describe : describe.skip)('an untrusted server certificate', () => {
  const REJECTED = { code: 2013, sourceKind: 'auth' };
  let server;
  let port;

  beforeAll(async () => {
    server = https.createServer({
      key: fs.readFileSync(path.join(dir, 'key.pem')),
      cert: fs.readFileSync(path.join(dir, 'cert.pem')),
    });
    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
    port = server.address().port;
  });
  afterAll(() => new Promise((resolve) => server.close(resolve)));

  test('REST', async () => {
    const client = new RestClient({ apiKey: 'test-key', baseUrl: `https://127.0.0.1:${port}` });
    const error = await client.stock.intraday.quote({ symbol: '2330' }).then(() => null, (e) => e);
    expect(error).toMatchObject(REJECTED);
    expect(error.message).toContain('invalid peer certificate');
  });

  test.each(['stock', 'futopt'])('WebSocket %s', async (product) => {
    const ws = new WebSocketClient({
      apiKey: 'test-key',
      baseUrl: `wss://127.0.0.1:${port}`,
      reconnect: { enabled: false },
    })[product];
    const events = [];
    ws.on('error', (error) => events.push(error.code));
    const error = await ws.connect().then(() => null, (e) => e);
    expect(error).toMatchObject(REJECTED);
    expect(error.message).toContain('invalid peer certificate');
    expect(events).toEqual([2013]);
  });
});

afterAll(() => fs.rmSync(dir, { recursive: true, force: true }));
