from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.ownership.director_holdings('2330', from_date='2026-07', to_date='2026-08')
print(result)
