use easydict::EasyDict;

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(EasyDict).await
}
