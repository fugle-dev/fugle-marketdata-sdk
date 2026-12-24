const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'YOUR_API_KEY' });
  const result = await client.stock.ownership.etfHoldings({ symbol: '0050', from: '2026-05-21', to: '2026-05-21' });
  console.log(result);
}

main().catch(console.error);
