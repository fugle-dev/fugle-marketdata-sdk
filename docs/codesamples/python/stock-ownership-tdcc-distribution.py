from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.ownership.tdcc_distribution(symbol='2330', from_='2026-08-07', to='2026-08-07')
print(result)
