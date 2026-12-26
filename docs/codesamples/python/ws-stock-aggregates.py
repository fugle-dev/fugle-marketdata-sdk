from fugle_marketdata import WebSocketClient
import time

client = WebSocketClient(api_key='YOUR_API_KEY')
stock = client.stock
stock.on('raw_message', print)
stock.connect()
stock.subscribe('aggregates', '2330')

# Runs until you stop it (Ctrl+C).
while True:
    time.sleep(1)
