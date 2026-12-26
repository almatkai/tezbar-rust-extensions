#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_14::run("super-productivity").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
