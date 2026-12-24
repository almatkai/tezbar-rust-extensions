#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_web_links::run("wayback-machine").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
