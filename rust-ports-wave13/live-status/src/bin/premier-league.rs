#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_live_status::run("premier-league").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
