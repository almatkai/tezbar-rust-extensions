#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_media_04::run("redirect-trace").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
