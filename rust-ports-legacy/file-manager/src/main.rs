#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    file_manager::run().await
}
