#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_work_services::run("reclaim-ai").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
