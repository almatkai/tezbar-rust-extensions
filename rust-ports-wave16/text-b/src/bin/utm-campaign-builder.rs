#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_text_b::run("utm-campaign-builder").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
