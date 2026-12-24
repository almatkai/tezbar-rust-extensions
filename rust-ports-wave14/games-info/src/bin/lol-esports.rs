#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_games_info::run("lol-esports").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
