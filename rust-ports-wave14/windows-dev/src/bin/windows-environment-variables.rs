#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_windows_dev::run("windows-environment-variables").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
