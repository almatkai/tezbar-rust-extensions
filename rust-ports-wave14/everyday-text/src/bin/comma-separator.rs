#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_everyday_text::run("comma-separator").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
