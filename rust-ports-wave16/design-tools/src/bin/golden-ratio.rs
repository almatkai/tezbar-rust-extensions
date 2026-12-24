#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_design_tools::run("golden-ratio").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
