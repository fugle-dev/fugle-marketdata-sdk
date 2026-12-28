use fugle_marketdata::websocket::{ConnectionConfig, ConnectionEvent, StockSubscription};
use fugle_marketdata::{AuthRequest, Channel, StreamItem, WebSocketClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("YOUR_API_KEY"));
    let client = WebSocketClient::new(config);
    let stream = client.stream_receiver();
    client.connect()?;
    client.subscribe(StockSubscription::new(Channel::Aggregates, "2330"))?;

    // Runs until you stop it (Ctrl+C) or the connection ends for good.
    while let Ok(item) = stream.receive() {
        match item {
            StreamItem::Message(message) => println!("{}", message.raw),
            StreamItem::Event(ConnectionEvent::Error(error)) => {
                eprintln!("Error {}: {}", error.code, error.message)
            }
            _ => {}
        }
    }
    Ok(())
}
