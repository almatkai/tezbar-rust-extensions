#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_games_info::run("esports-pass").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
