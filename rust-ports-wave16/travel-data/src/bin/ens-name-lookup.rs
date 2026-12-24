#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w16_travel_data::run("ens-name-lookup").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
