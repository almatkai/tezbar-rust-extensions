#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_11::run("escape-regexp-characters").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
