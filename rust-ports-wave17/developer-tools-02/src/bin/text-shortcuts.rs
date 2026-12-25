#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_developer_tools_02::run("text-shortcuts").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
