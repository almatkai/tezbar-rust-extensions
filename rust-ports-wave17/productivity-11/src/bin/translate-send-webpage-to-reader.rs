#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_11::run("translate-send-webpage-to-reader").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
