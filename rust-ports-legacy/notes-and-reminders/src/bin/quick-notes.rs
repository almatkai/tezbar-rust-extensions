use tezbar_notes_and_reminders::{run, Port};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    run(Port::QuickNotes).await
}
