#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_language_lookup::run("wordreference").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
