#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_media_04::run("real-debrid-manager").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
