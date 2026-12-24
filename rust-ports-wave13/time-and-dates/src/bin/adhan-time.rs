#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_time_and_dates::run("adhan-time").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
