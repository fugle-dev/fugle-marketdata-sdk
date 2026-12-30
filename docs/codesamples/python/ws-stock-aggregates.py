from fugle_marketdata import WebSocketClient
import time

client = WebSocketClient(api_key='YOUR_API_KEY')
stock = client.stock
stock.on('message', print)
stock.connect()
stock.subscribe({'channel': 'aggregates', 'symbol': '2330'})

# Runs until you stop it (Ctrl+C).
while True:
    time.sleep(1)
