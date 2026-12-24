use tezbar_productivity_ports::{run, Port};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    run(Port::Bookmarks).await
}
