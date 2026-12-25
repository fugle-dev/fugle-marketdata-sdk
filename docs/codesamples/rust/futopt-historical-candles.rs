use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client
        .futopt()
        .historical()
        .candles()
        .symbol("TXF")
        .contract_month("1!")
        .from("2026-08-17")
        .to("2026-08-21")
        .fields("open,high,low,close,volume,change")
        .send()?;
    println!("{result}");
    Ok(())
}
