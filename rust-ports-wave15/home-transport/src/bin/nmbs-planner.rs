#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_home_transport::run("nmbs-planner").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
