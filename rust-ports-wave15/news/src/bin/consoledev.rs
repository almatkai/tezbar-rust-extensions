#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_news::run("consoledev").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
