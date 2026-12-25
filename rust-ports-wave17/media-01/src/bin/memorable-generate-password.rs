#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_media_01::run("memorable-generate-password").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
