#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_media_services::run("youtube").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
