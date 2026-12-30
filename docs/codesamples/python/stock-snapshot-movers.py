from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.snapshot.movers(market='TSE', direction='up', change='percent')
print(result)
