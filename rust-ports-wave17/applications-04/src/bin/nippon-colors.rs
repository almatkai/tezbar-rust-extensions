#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_applications_04::run("nippon-colors").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
