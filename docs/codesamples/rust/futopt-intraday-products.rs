use fugle_marketdata::{Auth, ContractType, FutOptType, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()));
    let result = client
        .futopt()
        .intraday()
        .products()
        .typ(FutOptType::Future)
        .exchange("TAIFEX")
        .contract_type(ContractType::Stock)
        .send()?;
    println!("{result}");
    Ok(())
}
