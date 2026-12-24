#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_media_c::run("chords-and-tabs").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
