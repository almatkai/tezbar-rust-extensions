#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_web_03::run("2fa-directory").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
