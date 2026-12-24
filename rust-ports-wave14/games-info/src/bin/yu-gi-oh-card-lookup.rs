#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_games_info::run("yu-gi-oh-card-lookup").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
