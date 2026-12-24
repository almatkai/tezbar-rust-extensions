#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_mac_desktop_controls::run(tezbar_mac_desktop_controls::Port::InputSwitcher).await
}
