#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_ai_b::run("kagi-fastgpt").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
