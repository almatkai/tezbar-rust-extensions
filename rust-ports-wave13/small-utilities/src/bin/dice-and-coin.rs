#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_small_utilities::run("dice-and-coin").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
