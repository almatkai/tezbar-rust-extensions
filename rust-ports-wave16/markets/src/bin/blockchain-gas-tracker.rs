#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_markets::run("blockchain-gas-tracker").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
