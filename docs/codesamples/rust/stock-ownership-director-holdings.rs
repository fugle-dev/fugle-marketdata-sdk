use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client
        .stock()
        .ownership()
        .director_holdings()
        .symbol("2330")
        .from("2026-07")
        .to("2026-08")
        .send()?;
    println!("{result}");
    Ok(())
}
