/**
 * Errors the Node binding raises itself carry the numeric code of
 * docs/errors.md rather than napi's `'GenericFailure'` (#412).
 */

const { WebSocketClient } = require('../');

const PRODUCTS = ['stock', 'futopt'];
const client = () => new WebSocketClient({ apiKey: 'test-key', baseUrl: 'ws://127.0.0.1:1' });

function thrown(fn) {
  try {
    fn();
  } catch (err) {
    return err;
  }
  throw new Error('expected a throw');
}

const coded = (code, sourceKind, message) => ({
  code,
  sourceKind,
  message,
  status: null,
  body: null,
  requestId: null,
  headers: {},
});

const fields = ({ code, sourceKind, message, status, body, requestId, headers }) => ({
  code,
  sourceKind,
  message,
  status,
  body,
  requestId,
  headers,
});

describe.each(PRODUCTS)('%s commands while not connected are 2001', (product) => {
  it.each([
    ['subscribe', (ws) => ws.subscribe({ channel: 'trades', symbol: '2330' })],
    ['unsubscribe', (ws) => ws.unsubscribe('some-id')],
    ['ping', (ws) => ws.ping()],
    ['subscriptions', (ws) => ws.subscriptions()],
  ])('%s()', (_name, call) => {
    const err = thrown(() => call(client()[product]));
    expect(fields(err)).toEqual(coded(2001, 'network', 'Not connected. Call connect() first.'));
  });
});

describe('invalid message queue options are 1004', () => {
  it.each([
    [{ messageBuffer: 0 }, 'messageBuffer must be a positive integer'],
    [
      { messageOverflow: 'drop_oldest' },
      "messageOverflow must be 'dropNewest', 'dropOldest' or 'unbounded', got \"drop_oldest\"",
    ],
  ])('%j', (options, message) => {
    const err = thrown(() => new WebSocketClient({ apiKey: 'test-key', ...options }));
    expect(fields(err)).toEqual(coded(1004, 'client', message));
  });
});

describe.each(PRODUCTS)('%s missing or conflicting fields are 1005', (product) => {
  it.each([
    ['subscribe', { symbol: '2330' }, "Missing 'channel' field"],
    ['subscribe', { channel: 'trades' }, "subscribe() requires 'symbol' or 'symbols'"],
    ['subscribe', { channel: 'trades', symbols: [] }, 'subscribe({symbols:[]}) is empty - provide at least one symbol'],
    [
      'subscribe',
      { channel: 'trades', symbol: '2330', symbols: ['2317'] },
      "subscribe() accepts either 'symbol' or 'symbols', not both",
    ],
    ['unsubscribe', {}, "unsubscribe() requires 'id', 'ids' or 'channel'"],
    ['unsubscribe', { ids: [] }, 'unsubscribe({ids:[]}) is empty - provide at least one id'],
    ['unsubscribe', { id: 'a', ids: ['b'] }, "unsubscribe() accepts either 'id' or 'ids', not both"],
    ['unsubscribe', { channel: 'trades' }, "unsubscribe() requires 'symbol' or 'symbols'"],
  ])('%s(%j)', (method, options, message) => {
    const err = thrown(() => client()[product][method](options));
    expect(fields(err)).toEqual(coded(1005, 'client', message));
  });
});

describe.each(PRODUCTS)('%s unknown event names are 1005', (product) => {
  it.each(['on', 'once', 'addListener'])('%s()', (method) => {
    const err = thrown(() => client()[product][method]('bogus', () => {}));
    expect(fields(err)).toEqual(
      coded(
        1005,
        'client',
        'Unknown event type: bogus. Valid events: message, connect, disconnect, reconnect, error, authenticated, unauthenticated, messagesDropped',
      ),
    );
  });
});

it('a wrongly typed option stays a TypeError', () => {
  const err = thrown(() => new WebSocketClient({ apiKey: 'test-key', messageBuffer: -1 }));
  // By name: jest's sandbox has its own TypeError.
  expect(err.name).toBe('TypeError');
  expect(err.code).toBeUndefined();
});
