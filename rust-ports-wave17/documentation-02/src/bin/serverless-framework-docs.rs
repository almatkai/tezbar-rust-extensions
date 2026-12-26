#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_documentation_02::run("serverless-framework-docs").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
