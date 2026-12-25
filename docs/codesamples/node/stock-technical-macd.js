const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'YOUR_API_KEY' });
  const result = await client.stock.technical.macd({
    symbol: '2330',
    from: '2024-08-01',
    to: '2024-08-10',
    timeframe: 'D',
    fast: 12,
    slow: 26,
    signal: 9,
  });
  console.log(result);
}

main().catch(console.error);
