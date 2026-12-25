#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_other_02::run("readwise-to-tana").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
