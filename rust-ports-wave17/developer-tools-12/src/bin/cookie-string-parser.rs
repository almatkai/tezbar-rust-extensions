#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_developer_tools_12::run("cookie-string-parser").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
