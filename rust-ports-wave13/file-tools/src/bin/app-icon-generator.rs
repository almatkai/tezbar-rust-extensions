#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_file_tools::run("app-icon-generator").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
