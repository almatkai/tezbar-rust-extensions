#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_news_01::run("send-to-e-reader").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
