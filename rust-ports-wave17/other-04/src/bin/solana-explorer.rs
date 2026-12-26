#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_other_04::run("solana-explorer").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
