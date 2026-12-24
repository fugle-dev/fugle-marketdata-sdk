const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'YOUR_API_KEY' });
  const result = await client.stock.corporateActions.dividends({ start_date: '2025-08-26', end_date: '2026-01-08' });
  console.log(result);
}

main().catch(console.error);
