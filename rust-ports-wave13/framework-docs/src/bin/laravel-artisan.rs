#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_framework_docs::run("laravel-artisan").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
