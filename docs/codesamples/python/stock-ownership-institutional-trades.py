from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.ownership.institutional_trades('2330', from_date='2026-08-13', to_date='2026-08-13')
print(result)
