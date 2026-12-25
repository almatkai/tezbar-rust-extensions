#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_developer_tools_05::run("node-version-manager").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
