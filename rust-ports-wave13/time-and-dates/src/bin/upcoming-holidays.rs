#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_time_and_dates::run("upcoming-holidays").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
