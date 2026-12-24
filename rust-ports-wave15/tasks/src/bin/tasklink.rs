#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_tasks::run("tasklink").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
