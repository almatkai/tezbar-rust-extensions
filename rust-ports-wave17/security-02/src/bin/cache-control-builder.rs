#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_security_02::run("cache-control-builder").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
