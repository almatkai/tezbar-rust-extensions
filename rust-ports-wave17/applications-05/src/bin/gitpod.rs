#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_applications_05::run("gitpod").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
