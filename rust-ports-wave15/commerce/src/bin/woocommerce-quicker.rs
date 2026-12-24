#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_commerce::run("woocommerce-quicker").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
