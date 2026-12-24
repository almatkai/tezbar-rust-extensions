#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_notes_and_home::run("penpot").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
