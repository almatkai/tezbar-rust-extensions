#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_self_hosted_ops::run("coolify").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
