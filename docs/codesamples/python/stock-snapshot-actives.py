from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.snapshot.actives('TSE', 'value')
print(result)
