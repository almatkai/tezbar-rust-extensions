#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_links_b::run("save-to-cubox").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
