use fugle_marketdata::websocket::{ConnectionConfig, StockSubscription};
use fugle_marketdata::{AuthRequest, Channel, StreamItem, WebSocketClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("YOUR_API_KEY"));
    let client = WebSocketClient::new(config);
    let stream = client.stream_receiver();
    client.connect()?;
    client.subscribe(StockSubscription::new(Channel::Aggregates, "2330"))?;

    // Runs until you stop it (Ctrl+C) or the connection ends for good.
    while let Ok(item) = stream.receive() {
        if let StreamItem::Message(message) = item {
            println!("{}", message.raw);
        }
    }
    Ok(())
}
