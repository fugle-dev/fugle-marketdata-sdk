use fugle_marketdata::websocket::{ConnectionConfig, ConnectionEvent};
use fugle_marketdata::{
    AuthRequest, FutOptChannel, FutOptSubscription, StreamItem, WebSocketClient,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = ConnectionConfig::fugle_futopt(AuthRequest::with_api_key("YOUR_API_KEY"));
    let client = WebSocketClient::new(config);
    let stream = client.stream_receiver();
    client.connect()?;
    client.subscribe_futopt(FutOptSubscription::new(FutOptChannel::Aggregates, "TXF1!"))?;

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
