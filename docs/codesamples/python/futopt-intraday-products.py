from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.futopt.intraday.products('FUTURE', exchange='TAIFEX', contract_type='S')
print(result)
