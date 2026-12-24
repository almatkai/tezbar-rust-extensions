use tezbar_knowledge_ports::{run, Port};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    run(Port::Obsidian).await
}
