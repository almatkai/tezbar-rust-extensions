#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(tezbar_dates_and_paths::timezone::Adapter::default()).await
}
