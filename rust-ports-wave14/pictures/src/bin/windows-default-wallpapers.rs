#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_pictures::run("windows-default-wallpapers").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
