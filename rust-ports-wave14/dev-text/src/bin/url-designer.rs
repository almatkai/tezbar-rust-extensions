#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_dev_text::run("url-designer").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
