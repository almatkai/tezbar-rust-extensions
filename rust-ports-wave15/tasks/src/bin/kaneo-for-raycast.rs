#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_tasks::run("kaneo-for-raycast").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
