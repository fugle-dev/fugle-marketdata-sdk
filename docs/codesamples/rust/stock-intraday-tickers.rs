use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client
        .stock()
        .intraday()
        .tickers()
        .typ("EQUITY")
        .exchange("TWSE")
        .is_normal(true)
        .send()?;
    println!("{result}");
    Ok(())
}
