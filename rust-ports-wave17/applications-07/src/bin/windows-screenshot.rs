#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_applications_07::run("windows-screenshot").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
