const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'YOUR_API_KEY' });
  const result = await client.stock.technical.bb({
    symbol: '2330',
    from: '2024-08-01',
    to: '2024-08-10',
    timeframe: 'D',
    period: 20,
  });
  console.log(result);
}

main().catch(console.error);
