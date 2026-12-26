#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_other_05::run("bookstack").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
