use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client
        .stock()
        .corporate_actions()
        .listing_applicants()
        .start_date("2025-01-07")
        .end_date("2026-01-07")
        .send()?;
    println!("{result}");
    Ok(())
}
