#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_home_transport::run("bikeshare-station-status").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
