#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_coding_agents::run("opencodex-usage").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
