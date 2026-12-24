#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_packages_b::run("search-rubygems").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
