use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client
        .stock()
        .technical()
        .kdj()
        .symbol("2330")
        .from("2024-08-01")
        .to("2024-08-10")
        .timeframe("D")
        .r_period(9)
        .k_period(3)
        .d_period(3)
        .send()?;
    println!("{result}");
    Ok(())
}
