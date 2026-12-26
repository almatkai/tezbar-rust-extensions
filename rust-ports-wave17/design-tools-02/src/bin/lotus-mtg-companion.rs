#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_design_tools_02::run("lotus-mtg-companion").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
