const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'YOUR_API_KEY' });
  const result = await client.stock.technical.kdj({
    symbol: '2330',
    from: '2024-08-01',
    to: '2024-08-10',
    timeframe: 'D',
    rPeriod: 9,
    kPeriod: 3,
    dPeriod: 3,
  });
  console.log(result);
}

main().catch(console.error);
