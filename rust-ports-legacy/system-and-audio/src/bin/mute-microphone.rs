#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(tezbar_system_and_audio_ports::microphone::Microphone::default())
        .await
}
