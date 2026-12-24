use tezbar_date_text_utilities::{run, Port};

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), String> {
    run(Port::YearInProgress).await
}
