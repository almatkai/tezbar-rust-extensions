#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_lookups::run("number-research").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
