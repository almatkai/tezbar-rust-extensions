#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    prompt_tools::run(prompt_tools::Port::Perplexity).await
}
