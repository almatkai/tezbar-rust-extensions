#[tokio::main(flavor = "current_thread")]
async fn main() {
    tezbar_public_productivity::run(tezbar_public_productivity::Port::GitHub).await;
}
