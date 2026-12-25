#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_documentation_01::run("search-shopify-liquid-documentation").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
