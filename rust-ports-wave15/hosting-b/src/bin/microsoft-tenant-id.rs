#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_hosting_b::run("microsoft-tenant-id").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
