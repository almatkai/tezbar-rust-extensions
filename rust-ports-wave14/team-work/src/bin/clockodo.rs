#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_team_work::run("clockodo").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
