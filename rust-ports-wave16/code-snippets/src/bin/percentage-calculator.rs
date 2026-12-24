#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_code_snippets::run("percentage-calculator").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
