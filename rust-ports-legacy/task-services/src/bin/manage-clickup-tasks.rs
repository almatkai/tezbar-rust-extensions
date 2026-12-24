use tezbar_task_services_ports::{run, Provider};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    run(Provider::ClickUp).await
}
