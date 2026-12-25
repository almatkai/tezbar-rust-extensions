#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_06::run("notion_researcher").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
