from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.futopt.intraday.candles('TXF1!', timeframe='30')
print(result)
