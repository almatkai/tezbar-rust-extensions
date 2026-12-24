#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_work_tracking_ports::run(tezbar_work_tracking_ports::Provider::GitLab).await
}
