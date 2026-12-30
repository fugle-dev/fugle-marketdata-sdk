from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.ownership.etf_holdings(symbol='0050', from_='2026-05-21', to='2026-05-21')
print(result)
