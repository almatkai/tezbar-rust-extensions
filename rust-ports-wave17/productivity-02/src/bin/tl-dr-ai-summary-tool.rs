#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_02::run("tl-dr-ai-summary-tool").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
