use tezbar_local_reference_catalogs::{run, Catalog};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = run(Catalog::Claude).await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
