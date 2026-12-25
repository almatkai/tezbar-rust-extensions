#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_design_tools_01::run("ssh-tunnel-manager").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
