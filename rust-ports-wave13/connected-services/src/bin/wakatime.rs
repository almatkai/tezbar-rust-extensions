#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_connected_services::run("wakatime").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
