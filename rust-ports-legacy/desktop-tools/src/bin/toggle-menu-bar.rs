use tezbar_desktop_tool_ports::{run, Port};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    run(Port::ToggleMenuBar).await
}
