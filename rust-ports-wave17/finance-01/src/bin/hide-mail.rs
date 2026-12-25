#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_finance_01::run("hide-mail").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
