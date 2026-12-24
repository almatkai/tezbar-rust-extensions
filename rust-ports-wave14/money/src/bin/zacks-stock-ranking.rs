#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_money::run("zacks-stock-ranking").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
