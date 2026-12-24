use tezbar_browser_launchers::Browser;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(Browser::Firefox).await
}
