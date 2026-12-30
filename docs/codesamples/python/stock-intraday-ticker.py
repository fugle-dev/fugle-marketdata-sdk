from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.intraday.ticker(symbol='2330')
print(result)
