#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_ai_b::run("openrouter-quick-actions").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
