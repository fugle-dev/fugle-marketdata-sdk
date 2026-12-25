use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client
        .stock()
        .ownership()
        .tdcc_distribution()
        .symbol("2330")
        .from("2026-08-07")
        .to("2026-08-07")
        .send()?;
    println!("{result}");
    Ok(())
}
