#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_home_transport::run("wled-controller").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
