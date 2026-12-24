const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'YOUR_API_KEY' });
  const result = await client.stock.corporateActions.listingApplicants({ start_date: '2025-01-07', end_date: '2026-01-07' });
  console.log(result);
}

main().catch(console.error);
