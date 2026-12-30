/**
 * A subscribe the server refuses at the subscription limit reaches `error` as
 * code 3007, and the server's 1001 still reaches `message` (#624).
 */

const { WebSocketServer } = require('ws');
const { WebSocketClient } = require('../');

/** A server that acks auth and refuses every `subscribe`, echoing its `requestId`. */
function startServer(requestIds) {
  return new Promise((resolve) => {
    const wss = new WebSocketServer({ host: '127.0.0.1', port: 0 });
    wss.on('connection', (socket) => {
      socket.on('message', (raw) => {
        const frame = JSON.parse(raw.toString());
        if (frame.event === 'auth') {
          socket.send(JSON.stringify({ event: 'authenticated', data: {} }));
        } else if (frame.event === 'subscribe') {
          requestIds.push(frame.requestId);
          socket.send(JSON.stringify({
            event: 'error',
            code: 1001,
            data: { message: 'Subscription limit exceeded' },
            requestId: frame.requestId,
          }));
        }
      });
    });
    wss.on('listening', () => resolve(wss));
  });
}

async function waitFor(predicate, timeoutMs = 5000) {
  const deadline = Date.now() + timeoutMs;
  while (!predicate()) {
    if (Date.now() > deadline) throw new Error(`condition not met within ${timeoutMs}ms`);
    await new Promise((r) => setTimeout(r, 20));
  }
}

describe.each(['stock', 'futopt'])('%s refused subscription', (product) => {
  it('is reported as 3007, and the message still arrives', async () => {
    const requestIds = [];
    const wss = await startServer(requestIds);
    const { port } = wss.address();
    const ws = new WebSocketClient({ apiKey: 'test-key', baseUrl: `ws://127.0.0.1:${port}` })[product];
    const errors = [];
    const refusals = [];
    ws.on('error', (err) => errors.push(err));
    ws.on('message', (raw) => {
      const message = JSON.parse(raw);
      if (message.event === 'error') refusals.push(message);
    });

    try {
      await ws.connect();
      ws.subscribe({ channel: 'trades', symbol: '2330' });
      await waitFor(() => errors.length > 0 && refusals.length > 0);

      expect(requestIds).toEqual([expect.stringMatching(/^fm:\d+:\d+$/)]);
      expect(errors).toHaveLength(1);
      expect(errors[0].code).toBe(3007);
      expect(errors[0].message).toContain('trades:2330');
      expect(refusals).toEqual([expect.objectContaining({ code: 1001, requestId: requestIds[0] })]);
    } finally {
      ws.disconnect();
      for (const socket of wss.clients) socket.terminate();
      await new Promise((resolve) => wss.close(resolve));
    }
  });
});
