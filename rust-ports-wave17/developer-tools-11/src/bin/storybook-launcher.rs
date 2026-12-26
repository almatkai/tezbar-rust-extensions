#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_developer_tools_11::run("storybook-launcher").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
