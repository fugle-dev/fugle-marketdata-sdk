from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.historical.candles(
    '0050',
    from_date='2023-02-06',
    to_date='2023-02-08',
    fields='open,high,low,close,volume,change',
)
print(result)
