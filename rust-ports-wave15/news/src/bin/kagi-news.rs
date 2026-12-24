#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_news::run("kagi-news").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
