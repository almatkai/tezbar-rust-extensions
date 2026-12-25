#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_communication_02::run("v0-by-vercel").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
