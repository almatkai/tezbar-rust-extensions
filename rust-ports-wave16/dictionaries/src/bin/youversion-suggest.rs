#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_dictionaries::run("youversion-suggest").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
