#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_web_01::run("random-text-picker").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
