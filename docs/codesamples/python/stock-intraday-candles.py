from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.intraday.candles(symbol='2330')
print(result)
