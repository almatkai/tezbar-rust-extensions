#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_data_03::run("rclone-raycast").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
