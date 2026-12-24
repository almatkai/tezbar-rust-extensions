#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_developer_local::run("gitignore").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
