/**
 * A custom root certificate the SDK cannot use makes connect() fail as a
 * configuration error (1004), after an `error` event, like any connect()
 * that fails (#459). Core reports it before the connection starts, without
 * an event of its own; it used to reject as aborted by disconnect() (2010).
 */

const { WebSocketClient } = require('..');

const CASES = [
  ['a malformed PEM', '-----BEGIN CERTIFICATE-----\nnot base64!!\n-----END CERTIFICATE-----\n'],
  ['no PEM at all', 'not a certificate'],
];

describe.each(['stock', 'futopt'])('%s', (product) => {
  test.each(CASES)('connect() rejects with 1004: %s', async (_name, content) => {
    const ws = new WebSocketClient({
      apiKey: 'test-key',
      baseUrl: 'wss://127.0.0.1:1',
      tlsRootCertPem: Buffer.from(content),
    })[product];
    const events = [];
    ws.on('error', (error) => events.push(['error', error.code]));
    ws.on('disconnect', () => events.push(['disconnect']));

    // Twice: the failure leaves the client able to connect again.
    for (let i = 0; i < 2; i += 1) {
      events.length = 0;
      const error = await ws.connect().then(() => null, (e) => e);
      expect(error).toMatchObject({ code: 1004, sourceKind: 'client' });
      expect(error.message).toContain('invalid TLS root cert PEM');
      expect(events).toEqual([['error', 1004]]);
    }
  });
});
