#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_culture::run("bhagavad-gita-quotes").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
