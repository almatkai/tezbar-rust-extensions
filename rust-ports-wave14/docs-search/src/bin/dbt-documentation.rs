#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_docs_search::run("dbt-documentation").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
