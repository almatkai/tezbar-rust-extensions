#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_windows_tools::run("remote-desktop").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
