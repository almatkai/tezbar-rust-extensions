#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_ai_services::run("t3-chat").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
