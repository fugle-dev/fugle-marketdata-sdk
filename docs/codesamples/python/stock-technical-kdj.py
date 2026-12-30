from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.technical.kdj(
    symbol='2330',
    from_='2024-08-01',
    to='2024-08-10',
    timeframe='D',
    rPeriod=9,
    kPeriod=3,
    dPeriod=3,
)
print(result)
