#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_media_01::run("fetch-youtube-transcript").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
