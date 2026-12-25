#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_communication_01::run("smart-calendars-ai-create-events-using-ai").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
