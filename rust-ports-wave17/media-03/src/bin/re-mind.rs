#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_media_03::run("re-mind").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
