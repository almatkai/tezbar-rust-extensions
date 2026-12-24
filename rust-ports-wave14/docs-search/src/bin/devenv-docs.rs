#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_docs_search::run("devenv-docs").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
