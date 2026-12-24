const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'YOUR_API_KEY' });
  const result = await client.futopt.historical.candles({
    product: 'TXF',
    contractMonth: '1!',
    from: '2026-08-17',
    to: '2026-08-21',
    fields: 'open,high,low,close,volume,change',
  });
  console.log(result);
}

main().catch(console.error);
