#[tokio::main]
async fn main() -> Result<(), String> {
    tezbar_discovery_ports::run(tezbar_discovery_ports::Port::CursorDirectory).await
}
