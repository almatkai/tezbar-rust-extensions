use tezbar_browser_workflows::Workflow;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(Workflow::History).await
}
