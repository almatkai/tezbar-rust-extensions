#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_documentation_03::run("scrapbox-search").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
