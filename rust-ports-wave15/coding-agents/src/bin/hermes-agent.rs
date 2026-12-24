#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_coding_agents::run("hermes-agent").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
