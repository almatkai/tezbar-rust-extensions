#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_text_mix::run("number-formatter").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
