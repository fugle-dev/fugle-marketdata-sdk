const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'YOUR_API_KEY' });
  const result = await client.stock.historical.candles({
    symbol: '0050',
    from: '2023-02-06',
    to: '2023-02-08',
    fields: 'open,high,low,close,volume,change',
  });
  console.log(result);
}

main().catch(console.error);
