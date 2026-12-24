#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_hosting_b::run("spinupwp").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
