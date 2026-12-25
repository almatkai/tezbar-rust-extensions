#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_applications_01::run("twitter-trendscast").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
