#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_design_tools_02::run("wp-cli-command-explorer").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
