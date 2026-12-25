#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_media_01::run("two-factor-authentication-code-generator").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
