#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_time_b::run("unix-timestamp-converter").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
