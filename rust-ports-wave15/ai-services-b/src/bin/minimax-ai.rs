#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_ai_services_b::run("minimax-ai").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
