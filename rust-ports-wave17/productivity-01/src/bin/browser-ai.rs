#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_01::run("browser-ai").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
