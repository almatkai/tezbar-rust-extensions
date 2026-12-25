#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_communication_02::run("slack-templated-message").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
