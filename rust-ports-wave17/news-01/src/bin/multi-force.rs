#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_news_01::run("multi-force").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
