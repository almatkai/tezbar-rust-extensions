#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_packages_b::run("libraries-io").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
