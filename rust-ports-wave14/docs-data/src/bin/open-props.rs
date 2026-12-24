#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_docs_data::run("open-props").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
