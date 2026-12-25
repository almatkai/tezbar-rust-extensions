#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_applications_02::run("instagram-media-downloader").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
