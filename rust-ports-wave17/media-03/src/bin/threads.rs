#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_media_03::run("threads").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
