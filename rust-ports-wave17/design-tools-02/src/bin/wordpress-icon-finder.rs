#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_design_tools_02::run("wordpress-icon-finder").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
