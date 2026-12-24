#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_ops_b::run("pagerduty").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
