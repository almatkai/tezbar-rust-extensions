#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_team_work::run("bamboohr").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
