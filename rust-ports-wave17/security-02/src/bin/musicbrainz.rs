#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_security_02::run("musicbrainz").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
