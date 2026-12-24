#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_dev_text::run("bash-commands").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
