#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_data_02::run("better-uptime").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
