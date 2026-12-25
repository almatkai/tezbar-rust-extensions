#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_developer_tools_04::run("app-store-connect").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
