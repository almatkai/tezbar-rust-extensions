#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_applications_04::run("prism-launcher").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
