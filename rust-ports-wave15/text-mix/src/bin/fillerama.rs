#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_text_mix::run("fillerama").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
