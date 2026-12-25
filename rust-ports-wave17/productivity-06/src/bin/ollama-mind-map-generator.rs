#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_06::run("ollama-mind-map-generator").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
