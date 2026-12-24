#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(tezbar_device_companion_actions::keyboard_brightness::worker())
        .await
}
