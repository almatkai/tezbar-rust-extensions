use tezbar_terminal_utilities::Utility;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(Utility::TerminalFinder).await
}
