#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_accounts::run("guerrilla-mail").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
