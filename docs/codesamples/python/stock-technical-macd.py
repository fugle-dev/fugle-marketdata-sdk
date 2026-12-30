from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.technical.macd(
    symbol='2330',
    from_='2024-08-01',
    to='2024-08-10',
    timeframe='D',
    fast=12,
    slow=26,
    signal=9,
)
print(result)
