#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_media_01::run("obsidian-tasks").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
