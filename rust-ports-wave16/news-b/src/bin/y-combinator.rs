#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_news_b::run("y-combinator").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
