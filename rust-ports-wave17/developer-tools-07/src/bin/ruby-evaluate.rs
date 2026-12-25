#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_developer_tools_07::run("ruby-evaluate").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
