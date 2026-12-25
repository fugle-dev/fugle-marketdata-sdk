use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client
        .futopt()
        .historical()
        .daily()
        .product("TXF")
        .date("2026-10-02")
        .send()?;
    println!("{result}");
    Ok(())
}
