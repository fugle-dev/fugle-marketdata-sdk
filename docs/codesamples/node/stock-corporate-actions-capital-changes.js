const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'YOUR_API_KEY' });
  const result = await client.stock.corporateActions.capitalChanges({ start_date: '2025-01-01', end_date: '2026-01-09' });
  console.log(result);
}

main().catch(console.error);
