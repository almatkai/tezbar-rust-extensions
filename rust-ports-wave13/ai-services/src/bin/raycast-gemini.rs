#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_ai_services::run("raycast-gemini").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
