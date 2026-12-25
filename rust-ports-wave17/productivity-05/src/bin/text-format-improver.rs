#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_05::run("text-format-improver").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
