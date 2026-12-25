#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_media_02::run("tabler").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
