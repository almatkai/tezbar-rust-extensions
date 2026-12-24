#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_web_checks::run("grokipedia").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
