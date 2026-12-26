#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_09::run("u301-url-shortener").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
