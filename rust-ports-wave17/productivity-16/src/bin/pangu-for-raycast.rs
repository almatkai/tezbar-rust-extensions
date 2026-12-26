#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_16::run("pangu-for-raycast").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
