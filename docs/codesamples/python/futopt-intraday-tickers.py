from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.futopt.intraday.tickers('FUTURE', exchange='TAIFEX', product='TXF')
print(result)
