from fugle_marketdata import WebSocketClient
import time

client = WebSocketClient(api_key='YOUR_API_KEY')
futopt = client.futopt
futopt.on('message', print)
futopt.connect()
futopt.subscribe({'channel': 'aggregates', 'symbol': 'TXF1!'})

# Runs until you stop it (Ctrl+C).
while True:
    time.sleep(1)
