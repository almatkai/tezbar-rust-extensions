#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(tezbar_navigation_ports::raindrop::Adapter::production()?).await
}
