#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_dev_helpers::run("e18e-module-replacements").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
