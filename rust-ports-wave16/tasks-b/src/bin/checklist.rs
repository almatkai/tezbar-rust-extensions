#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_tasks_b::run("checklist").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
