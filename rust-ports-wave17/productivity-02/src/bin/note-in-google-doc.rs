#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_productivity_02::run("note-in-google-doc").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
