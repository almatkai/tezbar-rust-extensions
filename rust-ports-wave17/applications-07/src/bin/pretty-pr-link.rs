#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_applications_07::run("pretty-pr-link").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
