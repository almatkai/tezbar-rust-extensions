#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_13::run("monorepo-manager").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
