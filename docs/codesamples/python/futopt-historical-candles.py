from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.futopt.historical.candles(
    product='TXF',
    contractMonth='1!',
    from_='2026-08-17',
    to='2026-08-21',
    fields='open,high,low,close,volume,change',
)
print(result)
