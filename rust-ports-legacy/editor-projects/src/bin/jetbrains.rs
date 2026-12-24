#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_editor_projects::run(tezbar_editor_projects::Editor::JetBrains).await
}
