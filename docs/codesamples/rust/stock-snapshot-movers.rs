use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client
        .stock()
        .snapshot()
        .movers()
        .market("TSE")
        .direction("up")
        .change("percent")
        .send()?;
    println!("{result}");
    Ok(())
}
