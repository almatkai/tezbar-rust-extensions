#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_security_01::run("nanoid").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
