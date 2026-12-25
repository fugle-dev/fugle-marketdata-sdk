const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'YOUR_API_KEY' });
  const result = await client.stock.historical.stats({ symbol: '0050' });
  console.log(result);
}

main().catch(console.error);
