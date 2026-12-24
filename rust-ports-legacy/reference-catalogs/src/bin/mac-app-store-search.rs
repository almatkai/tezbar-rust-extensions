use tezbar_reference_catalogs::{run, Port};

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    run(Port::MacAppStoreSearch).await
}
