#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_other_05::run("china-ip-address").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
