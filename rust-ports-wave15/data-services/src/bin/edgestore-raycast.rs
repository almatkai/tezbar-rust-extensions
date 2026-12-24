#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w15_data_services::run("edgestore-raycast").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
