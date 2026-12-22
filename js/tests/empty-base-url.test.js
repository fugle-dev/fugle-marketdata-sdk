/**
 * `baseUrl: ''` is the default endpoint, as in 1.x (#415).
 */

const { RestClient, WebSocketClient } = require('../index');

describe("baseUrl: ''", () => {
  test('RestClient uses the default endpoint', () => {
    const client = new RestClient({ apiKey: 'test-key', baseUrl: '' });
    expect(client.baseUrl).toBe(new RestClient({ apiKey: 'test-key' }).baseUrl);
    expect(client.baseUrl).toBe('https://api.fugle.tw/marketdata/v1.0');
  });

  test.each(['stock', 'futopt'])('WebSocketClient.%s uses the default endpoint', (product) => {
    const empty = new WebSocketClient({ apiKey: 'test-key', baseUrl: '' })[product];
    const standard = new WebSocketClient({ apiKey: 'test-key' })[product];
    expect(empty.url).toBe(standard.url);
    expect(empty.url).toMatch(/^wss:\/\/api\.fugle\.tw\/marketdata\//);
  });
});
