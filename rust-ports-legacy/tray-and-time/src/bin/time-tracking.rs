use tezbar_tray_and_time::{run, Port};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    run(Port::TimeTracking).await
}
