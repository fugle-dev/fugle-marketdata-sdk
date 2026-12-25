use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client
        .futopt()
        .intraday()
        .candles()
        .symbol("TXF1!")
        .timeframe("30")
        .send()?;
    println!("{result}");
    Ok(())
}
