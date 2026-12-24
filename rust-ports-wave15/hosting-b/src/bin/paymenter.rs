#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_hosting_b::run("paymenter").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
