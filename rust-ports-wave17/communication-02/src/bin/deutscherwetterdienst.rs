#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_communication_02::run("deutscherwetterdienst").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
