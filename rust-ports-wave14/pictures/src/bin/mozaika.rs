#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_pictures::run("mozaika").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
