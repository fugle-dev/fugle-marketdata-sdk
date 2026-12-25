from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.ownership.etf_holdings('0050', from_date='2026-05-21', to_date='2026-05-21')
print(result)
