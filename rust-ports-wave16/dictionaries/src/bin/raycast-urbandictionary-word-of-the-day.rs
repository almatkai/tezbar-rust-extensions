#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_dictionaries::run("raycast-urbandictionary-word-of-the-day").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
