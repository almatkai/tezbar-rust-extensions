#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_travel_data::run("iata-code-decoder").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
