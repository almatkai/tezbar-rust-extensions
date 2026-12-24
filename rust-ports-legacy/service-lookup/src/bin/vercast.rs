use tezbar_service_lookup_ports::{run, Port};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    run(Port::Vercel).await
}
