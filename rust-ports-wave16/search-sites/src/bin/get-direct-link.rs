#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_search_sites::run("get-direct-link").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
