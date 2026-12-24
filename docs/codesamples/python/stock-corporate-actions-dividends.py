from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.corporate_actions.dividends(start_date='2025-08-26', end_date='2026-01-08')
print(result)
