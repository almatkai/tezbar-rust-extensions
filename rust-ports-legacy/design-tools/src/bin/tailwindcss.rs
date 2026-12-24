use tezbar_design_tool_ports::Port;

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(Port::Tailwind).await
}
