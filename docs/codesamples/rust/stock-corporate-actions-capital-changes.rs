use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client
        .stock()
        .corporate_actions()
        .capital_changes()
        .start_date("2025-01-01")
        .end_date("2026-01-09")
        .send()?;
    println!("{result}");
    Ok(())
}
