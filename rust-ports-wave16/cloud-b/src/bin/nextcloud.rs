#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_cloud_b::run("nextcloud").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
