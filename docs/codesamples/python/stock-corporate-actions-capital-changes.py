from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.corporate_actions.capital_changes(start_date='2025-01-01', end_date='2026-01-09')
print(result)
