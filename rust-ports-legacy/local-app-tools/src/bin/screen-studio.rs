use tezbar_local_app_tools::{run, Port};

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), String> {
    run(Port::ScreenStudio).await
}
