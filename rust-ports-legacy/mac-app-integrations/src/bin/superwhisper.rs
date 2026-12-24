use tezbar_mac_app_integrations::{run, Port};

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), String> {
    run(Port::Superwhisper).await
}
