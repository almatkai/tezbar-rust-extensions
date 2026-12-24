use tezbar_search_reference_ports::{run, Port};

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    run(Port::Cheatsheets).await
}
