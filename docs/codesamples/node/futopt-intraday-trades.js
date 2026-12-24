const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'YOUR_API_KEY' });
  const result = await client.futopt.intraday.trades({ symbol: 'TXF1!' });
  console.log(result);
}

main().catch(console.error);
