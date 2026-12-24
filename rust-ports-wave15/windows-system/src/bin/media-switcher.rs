#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_windows_system::run("media-switcher").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
