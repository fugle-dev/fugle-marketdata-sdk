use fugle_marketdata::{Auth, FutOptType, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client
        .futopt()
        .intraday()
        .tickers()
        .typ(FutOptType::Future)
        .exchange("TAIFEX")
        .product("TXF")
        .send()?;
    println!("{result}");
    Ok(())
}
