use tezbar_developer_reference_ports::{run, Port};

#[tokio::main]
async fn main() -> Result<(), String> {
    run(Port::HackerNews).await
}
