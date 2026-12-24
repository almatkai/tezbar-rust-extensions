#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_data_services::run("launchdarkly").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
