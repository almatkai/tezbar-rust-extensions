#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_pictures::run("duckduckgo-image-search").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
