#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_other_03::run("rescuetime-focus-session-trigger").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
