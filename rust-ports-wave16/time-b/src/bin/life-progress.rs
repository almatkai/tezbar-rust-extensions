#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_time_b::run("life-progress").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
