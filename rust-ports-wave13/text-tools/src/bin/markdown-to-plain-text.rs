#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_text_tools::run("markdown-to-plain-text").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
