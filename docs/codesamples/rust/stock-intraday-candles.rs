use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client.stock().intraday().candles().symbol("2330").send()?;
    println!("{result}");
    Ok(())
}
