#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_system_controls::run("wifi-password-reveal").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
