use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client
        .stock()
        .technical()
        .macd()
        .symbol("2330")
        .from("2024-08-01")
        .to("2024-08-10")
        .timeframe("D")
        .fast(12)
        .slow(26)
        .signal(9)
        .send()?;
    println!("{result}");
    Ok(())
}
