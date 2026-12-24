#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_sport_games::run("playnite-launcher").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
