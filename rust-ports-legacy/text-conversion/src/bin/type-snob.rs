#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(tezbar_text_conversion_ports::type_snob::TypeSnob).await
}
