const { WebSocketClient } = require('@fugle/marketdata');

async function main() {
  const client = new WebSocketClient({ apiKey: 'YOUR_API_KEY' });
  const stock = client.stock;
  stock.on('message', (message) => console.log(message));
  await stock.connect();
  stock.subscribe({ channel: 'aggregates', symbol: '2330' });
  // Runs until you stop it (Ctrl+C).
}

main().catch(console.error);
