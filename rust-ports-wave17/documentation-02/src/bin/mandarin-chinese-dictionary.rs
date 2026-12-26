#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_documentation_02::run("mandarin-chinese-dictionary").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
