use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client
        .stock()
        .historical()
        .candles()
        .symbol("0050")
        .from("2023-02-06")
        .to("2023-02-08")
        .fields("open,high,low,close,volume,change")
        .send()?;
    println!("{result}");
    Ok(())
}
