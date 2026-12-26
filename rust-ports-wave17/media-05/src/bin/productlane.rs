#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_media_05::run("productlane").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
