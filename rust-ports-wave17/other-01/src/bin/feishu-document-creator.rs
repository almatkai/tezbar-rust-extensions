#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_other_01::run("feishu-document-creator").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
