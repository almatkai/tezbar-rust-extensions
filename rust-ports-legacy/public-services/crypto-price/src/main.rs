use public_service_support::Http;

#[tokio::main(worker_threads = 2)]
async fn main() {
    let result = match Http::production() {
        Ok(http) => tezbar_crypto_price::run(http).await,
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
