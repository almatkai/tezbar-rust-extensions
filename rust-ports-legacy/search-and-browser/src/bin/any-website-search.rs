#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) =
        tezbar_search_browser_ports::run(tezbar_search_browser_ports::Port::Sites).await
    {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
