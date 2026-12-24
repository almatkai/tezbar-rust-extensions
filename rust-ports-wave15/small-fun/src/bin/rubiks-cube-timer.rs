#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_small_fun::run("rubiks-cube-timer").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
