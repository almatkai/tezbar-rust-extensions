#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_apple_app_workflows::run(tezbar_apple_app_workflows::Port::FaceTime).await
}
