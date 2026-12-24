#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_pictures::run("your-name-in-landsat").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
