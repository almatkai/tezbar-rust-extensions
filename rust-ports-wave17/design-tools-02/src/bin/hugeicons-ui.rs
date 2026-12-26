#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_design_tools_02::run("hugeicons-ui").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
