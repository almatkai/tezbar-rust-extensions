#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_media_info::run("letterboxd").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
