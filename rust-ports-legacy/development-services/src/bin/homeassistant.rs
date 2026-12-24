use tezbar_development_services_ports::{run, Provider};

#[tokio::main]
async fn main() -> Result<(), String> {
    run(Provider::HomeAssistant).await
}
