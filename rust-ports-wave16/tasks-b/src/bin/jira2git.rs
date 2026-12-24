#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_tasks_b::run("jira2git").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
