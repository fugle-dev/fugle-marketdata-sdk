const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'YOUR_API_KEY' });
  const result = await client.stock.snapshot.actives({ market: 'TSE', trade: 'value' });
  console.log(result);
}

main().catch(console.error);
