#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_windows_system::run("system-status").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
