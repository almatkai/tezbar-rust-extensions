#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w13_notes_services::run("fabric").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
