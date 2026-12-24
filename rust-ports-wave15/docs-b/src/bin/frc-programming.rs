#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_docs_b::run("frc-programming").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
