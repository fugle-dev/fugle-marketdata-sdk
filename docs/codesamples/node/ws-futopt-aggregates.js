const { WebSocketClient } = require('@fugle/marketdata');

async function main() {
  const client = new WebSocketClient({ apiKey: 'YOUR_API_KEY' });
  const futopt = client.futopt;
  futopt.on('message', (message) => console.log(message));
  await futopt.connect();
  futopt.subscribe({ channel: 'aggregates', symbol: 'TXF1!' });
  // Runs until you stop it (Ctrl+C).
}

main().catch(console.error);
