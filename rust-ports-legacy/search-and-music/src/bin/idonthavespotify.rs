#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_search_music::run(tezbar_search_music::Port::Music).await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
