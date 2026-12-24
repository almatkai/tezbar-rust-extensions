use tezbar_workspace_services_ports::{run, Provider};
#[tokio::main]
async fn main() -> Result<(), String> {
    run(Provider::Confluence).await
}
