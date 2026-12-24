const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'YOUR_API_KEY' });
  const result = await client.futopt.intraday.candles({ symbol: 'TXF1!', timeframe: '30' });
  console.log(result);
}

main().catch(console.error);
