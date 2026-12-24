#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_news::run("raycast-weekly-newsletter").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
