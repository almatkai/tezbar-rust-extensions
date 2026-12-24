#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_docs_search::run("prisma-docs-search").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
