#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_infrastructure::run("laravel-forge").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
