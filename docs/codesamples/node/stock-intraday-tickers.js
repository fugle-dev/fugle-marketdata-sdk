const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'YOUR_API_KEY' });
  const result = await client.stock.intraday.tickers({ type: 'EQUITY', exchange: 'TWSE', isNormal: true });
  console.log(result);
}

main().catch(console.error);
