#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_dev_helpers::run("definitelytyped").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
