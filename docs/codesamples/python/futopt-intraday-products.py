from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.futopt.intraday.products(type='FUTURE', exchange='TAIFEX', contractType='S')
print(result)
