#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(tezbar_mac_companion_tools::podcasts::Podcasts).await
}
