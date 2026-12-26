#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_15::run("esa-search").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
