#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_package_search::run("openrouter-model-search").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
