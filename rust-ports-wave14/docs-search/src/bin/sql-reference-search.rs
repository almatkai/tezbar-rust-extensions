#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_docs_search::run("sql-reference-search").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
