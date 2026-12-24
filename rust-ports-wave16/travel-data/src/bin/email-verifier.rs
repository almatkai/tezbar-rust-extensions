#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_travel_data::run("email-verifier").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
