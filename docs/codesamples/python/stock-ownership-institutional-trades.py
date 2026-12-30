from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.ownership.institutional_trades(symbol='2330', from_='2026-08-13', to='2026-08-13')
print(result)
