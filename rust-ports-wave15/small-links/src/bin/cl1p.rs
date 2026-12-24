#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_small_links::run("cl1p").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
