#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_02::run("elevenlabs-tts").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
