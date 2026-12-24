#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_tasks::run("habitify-raycast").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
