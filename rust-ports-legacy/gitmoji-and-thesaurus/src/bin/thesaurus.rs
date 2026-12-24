use tezbar_gitmoji_and_thesaurus::{run, Port};

#[tokio::main]
async fn main() {
    if let Err(error) = run(Port::Thesaurus).await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
