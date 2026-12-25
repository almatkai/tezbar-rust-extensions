#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_other_02::run("must").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
