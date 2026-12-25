const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'YOUR_API_KEY' });
  const result = await client.stock.intraday.volumes({ symbol: '2330' });
  console.log(result);
}

main().catch(console.error);
