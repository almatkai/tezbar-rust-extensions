#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_small_links::run("u2l").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
