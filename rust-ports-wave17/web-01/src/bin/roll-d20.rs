#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_web_01::run("roll-d20").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
