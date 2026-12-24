#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w14_self_hosted_ops::run("sendportal").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
