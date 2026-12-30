from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.intraday.tickers(type='EQUITY', exchange='TWSE', isNormal=True)
print(result)
