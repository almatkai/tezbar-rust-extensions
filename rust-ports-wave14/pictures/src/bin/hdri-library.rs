#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_pictures::run("hdri-library").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
