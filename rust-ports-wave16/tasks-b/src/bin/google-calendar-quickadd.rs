#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_tasks_b::run("google-calendar-quickadd").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
