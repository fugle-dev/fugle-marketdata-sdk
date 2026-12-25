use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client
        .stock()
        .ownership()
        .etf_holdings()
        .symbol("0050")
        .from("2026-05-21")
        .to("2026-05-21")
        .send()?;
    println!("{result}");
    Ok(())
}
