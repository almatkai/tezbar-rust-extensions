#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_packages_b::run("maven-central-repository").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
