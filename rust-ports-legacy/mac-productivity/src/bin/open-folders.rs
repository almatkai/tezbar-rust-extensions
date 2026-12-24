use tezbar_mac_productivity::{run, Port};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    run(Port::Folders).await
}
