#[tokio::main(flavor = "current_thread")]
async fn main() {
    use tezbar_tasks_and_planning::ticktick::TickTick;

    match TickTick::production() {
        Ok(port) => tezbar_tasks_and_planning::serve(port).await,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
