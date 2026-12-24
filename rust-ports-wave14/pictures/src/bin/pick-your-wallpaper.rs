#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_pictures::run("pick-your-wallpaper").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
