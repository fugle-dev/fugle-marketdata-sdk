use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client
        .stock()
        .ownership()
        .institutional_trades()
        .symbol("2330")
        .from("2026-08-13")
        .to("2026-08-13")
        .send()?;
    println!("{result}");
    Ok(())
}
