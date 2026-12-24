#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_documentation_and_text::run(tezbar_documentation_and_text::Port::Placeholder).await
}
