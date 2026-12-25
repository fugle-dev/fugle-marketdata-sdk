from fugle_marketdata import RestClient

client = RestClient(api_key='YOUR_API_KEY')
result = client.stock.corporate_actions.listing_applicants(start_date='2025-01-07', end_date='2026-01-07')
print(result)
