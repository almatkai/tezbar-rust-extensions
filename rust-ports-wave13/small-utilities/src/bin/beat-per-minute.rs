#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_small_utilities::run("beat-per-minute").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
