#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_share_and_mail::run("0x0").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
