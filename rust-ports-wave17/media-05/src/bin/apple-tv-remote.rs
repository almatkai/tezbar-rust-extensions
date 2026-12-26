#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_media_05::run("apple-tv-remote").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
