from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.ownership.tdcc_distribution('2330', from_date='2026-08-07', to_date='2026-08-07')
print(result)
