#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_web_links::run("url-unshortener").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
