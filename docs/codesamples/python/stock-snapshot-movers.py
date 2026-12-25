from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.snapshot.movers('TSE', 'up', 'percent')
print(result)
