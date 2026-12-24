#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_culture::run("vade-mecum").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
