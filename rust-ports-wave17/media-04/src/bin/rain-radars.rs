#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_media_04::run("rain-radars").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
