#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    simple_reminder::run().await
}
