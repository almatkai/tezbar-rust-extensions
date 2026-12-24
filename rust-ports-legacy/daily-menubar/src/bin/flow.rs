use tezbar_daily_menubar::flow::Flow;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(Flow::default()).await
}
