#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_docs_d::run("linux-command").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
