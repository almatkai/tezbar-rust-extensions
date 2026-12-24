use tezbar_developer_docs_ports::{run, Port};

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    run(Port::StackExchange).await
}
