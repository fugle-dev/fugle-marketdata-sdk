from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.futopt.historical.candles(
    'TXF',
    contract_month='1!',
    from_date='2026-08-17',
    to_date='2026-08-21',
    fields='open,high,low,close,volume,change',
)
print(result)
