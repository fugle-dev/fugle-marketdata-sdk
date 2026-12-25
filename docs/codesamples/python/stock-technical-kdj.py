from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.technical.kdj(
    '2330',
    from_date='2024-08-01',
    to_date='2024-08-10',
    timeframe='D',
    r_period=9,
    k_period=3,
    d_period=3,
)
print(result)
