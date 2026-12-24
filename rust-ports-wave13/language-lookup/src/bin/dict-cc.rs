#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_language_lookup::run("dict-cc").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
