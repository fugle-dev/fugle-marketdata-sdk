use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client
        .stock()
        .corporate_actions()
        .dividends()
        .start_date("2025-08-26")
        .end_date("2026-01-08")
        .send()?;
    println!("{result}");
    Ok(())
}
