from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.futopt.historical.daily(product='TXF', date='2026-10-02')
print(result)
