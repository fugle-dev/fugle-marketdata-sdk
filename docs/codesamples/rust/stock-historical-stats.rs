use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client.stock().historical().stats().symbol("0050").send()?;
    println!("{result}");
    Ok(())
}
