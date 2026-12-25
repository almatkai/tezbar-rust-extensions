#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_developer_tools_03::run("claude-code-config-switcher").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
