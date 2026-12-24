#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_packages_b::run("bundlephobia-search").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
