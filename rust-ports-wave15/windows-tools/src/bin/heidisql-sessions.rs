#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_windows_tools::run("heidisql-sessions").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
