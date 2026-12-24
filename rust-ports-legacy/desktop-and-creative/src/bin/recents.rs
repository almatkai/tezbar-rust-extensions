#[tokio::main]
async fn main() {
    if let Err(error) =
        tezbar_desktop_and_creative::run(tezbar_desktop_and_creative::Port::Recents).await
    {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
