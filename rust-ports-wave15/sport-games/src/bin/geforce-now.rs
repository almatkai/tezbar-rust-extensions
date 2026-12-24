#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_sport_games::run("geforce-now").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
