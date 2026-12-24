#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) =
        tezbar_public_reference_ports::run(tezbar_public_reference_ports::Port::F1Standings).await
    {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
