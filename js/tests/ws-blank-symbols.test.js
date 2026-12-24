/**
 * A call whose symbols are all blank is refused with 1005, like
 * `symbols: []` (#521).
 *
 * `subscribe({ channel: 'trades', symbol: '' })` used to return as if it had
 * worked and send `"symbols":[]`, so no data ever came. The check runs before
 * the connection is looked at. Next to a real symbol a blank one is dropped,
 * as in the other languages.
 */

const { WebSocketServer } = require('ws');
const { WebSocketClient } = require('../');

const PRODUCTS = ['stock', 'futopt'];
const BLANK = [
  { symbol: '' },
  { symbol: ' ' },
  { symbol: '\t\n' },
  { symbol: '\u3000' },
  { symbols: [''] },
  { symbols: ['', '  '] },
];

function thrown(fn) {
  try {
    fn();
  } catch (err) {
    return err;
  }
  throw new Error('expected a throw');
}

describe.each(PRODUCTS)('%s', (product) => {
  describe.each(['subscribe', 'unsubscribe'])('%s()', (method) => {
    test.each(BLANK)('%j is 1005 before connecting', (symbols) => {
      const ws = new WebSocketClient({ apiKey: 'test-key', baseUrl: 'ws://127.0.0.1:1' })[product];
      const err = thrown(() => ws[method]({ channel: 'trades', ...symbols }));
      expect({ code: err.code, sourceKind: err.sourceKind, message: err.message }).toEqual({
        code: 1005,
        sourceKind: 'client',
        message: `${method}(): at least one symbol is required`,
      });
    });
  });

  test.each([[''], [{ id: '' }], [{ ids: [''] }]])('unsubscribe(%j) names an id, not a symbol', (options) => {
    const ws = new WebSocketClient({ apiKey: 'test-key', baseUrl: 'ws://127.0.0.1:1' })[product];
    expect(thrown(() => ws.unsubscribe(options)).code).toBe(2001);
  });

  test('a refused call sends nothing; a blank next to a symbol is dropped', async () => {
    const frames = [];
    const wss = new WebSocketServer({ host: '127.0.0.1', port: 0 });
    await new Promise((resolve) => wss.on('listening', resolve));
    let gotLast;
    const last = new Promise((resolve) => (gotLast = resolve));
    wss.on('connection', (socket) => {
      socket.on('message', (raw) => {
        const { event, data } = JSON.parse(raw.toString());
        if (event === 'auth') {
          socket.send(JSON.stringify({ event: 'authenticated', data: {} }));
        } else if (event === 'subscribe' || event === 'unsubscribe') {
          frames.push([event, data]);
          if (data.channel === 'books') gotLast();
        }
      });
    });
    const ws = new WebSocketClient({ apiKey: 'test-key', baseUrl: `ws://127.0.0.1:${wss.address().port}` })[product];
    try {
      await ws.connect();
      for (const symbols of BLANK) {
        expect(() => ws.subscribe({ channel: 'trades', ...symbols })).toThrow();
        expect(() => ws.unsubscribe({ channel: 'trades', ...symbols })).toThrow();
      }
      ws.subscribe({ channel: 'trades', symbols: ['2330', ''] });
      ws.subscribe({ channel: 'books', symbols: [' 2330 ', ' ', '2317'] });
      await last;
      // Frames arrive in order, so one for a refused call would be here.
      expect(frames).toEqual([
        ['subscribe', { channel: 'trades', symbol: '2330' }],
        ['subscribe', { channel: 'books', symbols: ['2330', '2317'] }],
      ]);
    } finally {
      ws.disconnect();
      for (const socket of wss.clients) socket.terminate();
      await new Promise((resolve) => wss.close(resolve));
    }
  });
});
