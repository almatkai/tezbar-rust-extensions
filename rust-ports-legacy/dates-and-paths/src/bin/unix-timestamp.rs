#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(tezbar_dates_and_paths::unix_timestamp::Adapter::default()).await
}
