#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_10::run("control-d").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
