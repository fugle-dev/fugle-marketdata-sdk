const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'YOUR_API_KEY' });
  const result = await client.stock.ownership.directorHoldings({ symbol: '2330', from: '2026-07', to: '2026-08' });
  console.log(result);
}

main().catch(console.error);
