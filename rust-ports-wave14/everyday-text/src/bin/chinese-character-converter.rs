#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_everyday_text::run("chinese-character-converter").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
