#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_markets::run("banca-d-italia-currency-converter").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
