#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_media_03::run("zoxide-git-projects").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
