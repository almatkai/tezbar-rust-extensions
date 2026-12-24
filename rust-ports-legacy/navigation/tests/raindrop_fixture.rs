#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    let origin = std::env::var("NAVIGATION_QA_ORIGIN").map_err(|_| "Missing fixture origin")?;
    tezbar_extension_sdk::serve(tezbar_navigation_ports::raindrop::Adapter::loopback(
        &origin,
    )?)
    .await
}
