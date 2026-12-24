#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_docs_b::run("reka-ui").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
