const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'YOUR_API_KEY' });
  const result = await client.futopt.historical.daily({ product: 'TXF', date: '2026-10-02' });
  console.log(result);
}

main().catch(console.error);
