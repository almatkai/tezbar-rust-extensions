#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_docs_d::run("shopify-developer-changelog").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
