#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(error) = tezbar_w17_data_03::run("5devs").await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
