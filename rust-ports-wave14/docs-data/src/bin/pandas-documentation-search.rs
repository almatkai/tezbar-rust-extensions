#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_docs_data::run("pandas-documentation-search").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
