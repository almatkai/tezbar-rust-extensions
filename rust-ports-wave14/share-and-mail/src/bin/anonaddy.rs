#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_share_and_mail::run("anonaddy").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
