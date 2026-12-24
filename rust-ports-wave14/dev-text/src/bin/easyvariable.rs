#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_dev_text::run("easyvariable").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
