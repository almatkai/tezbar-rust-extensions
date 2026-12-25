#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_system_01::run("folder-cleaner").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
