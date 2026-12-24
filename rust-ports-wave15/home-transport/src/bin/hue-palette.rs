#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_home_transport::run("hue-palette").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
